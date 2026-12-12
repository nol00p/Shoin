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
/// and document searched, and the text is as the search found it: an edit
/// (`dd` of that line, `x` on it, an undo) ends it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Revealed {
    pane: PaneId,
    doc: usize,
    line: usize,
    revision: u64,
}

/// Where the cursor may rest on a rendered line: on what is drawn, past the
/// line's block markers and the blanks after them.
struct Rests {
    map: ConcealMap,
    /// The line's characters.
    chars: Vec<char>,
    /// `ConcealMap::body_start`, or 0.
    body: usize,
    len: usize,
}

/// The [`Rests`] of the last line a motion read, kept while its steps stay
/// on it: built once per line and motion, not once per step. `None` inside
/// for a line with nowhere to rest or shown raw.
type RestsCache = Option<(usize, Option<Rests>)>;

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

    /// The `n`th column past `col` the cursor may rest on, or the last there
    /// is; `None` when there is none past it. Stepped from `col`, not listed:
    /// a line can be a 200 KB paragraph.
    fn after(&self, col: usize, n: usize) -> Option<usize> {
        (col + 1..self.len).filter(|&c| self.rests_on(c)).take(n).last()
    }

    /// The same, before `col`.
    fn before(&self, col: usize, n: usize) -> Option<usize> {
        (0..col.min(self.len)).rev().filter(|&c| self.rests_on(c)).take(n).last()
    }

    /// `f`/`F`/`t`/`T` over the text as drawn, from `col`: the `n`th
    /// `target` drawn as itself (a hidden `*` is not there to find), and for
    /// a till the column the cursor rests on before it (after it, going
    /// back). `None` when there is none, or a till would not move.
    fn find(&self, col: usize, target: char, forward: bool, till: bool, n: usize) -> Option<usize> {
        let hit = |&c: &usize| self.chars[c] == target && c >= self.body && self.map.shows(c);
        let found = if forward {
            (col + 1..self.len).filter(hit).nth(n - 1)
        } else {
            (0..col.min(self.len)).rev().filter(hit).nth(n - 1)
        }?;
        let to = match (till, forward) {
            (false, _) => found,
            (true, true) => self.before(found, 1)?,
            (true, false) => self.after(found, 1)?,
        };
        (if forward { to > col } else { to < col }).then_some(to)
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

    /// The line a search revealed, while it holds in the focused pane, on
    /// the text the search found.
    fn search_revealed(&self) -> Option<usize> {
        self.revealed
            .filter(|r| (r.pane, r.doc, r.revision) == (self.focus_pane, self.current(), self.buffer.revision))
            .map(|r| r.line)
    }

    /// Whether `line` of the current document is drawn rendered (concealed)
    /// this frame, the cursor's line included: false for the lines in the
    /// active set, and for every line with concealment off.
    pub(crate) fn line_rendered(&self, line: usize) -> bool {
        // A whole drawing in a characterwise cut contributes its source
        // verbatim. Once edited, the same line may hold ordinary text.
        let source = self.drawn_source.as_ref().is_some_and(|(revision, block)| {
            *revision == self.buffer.revision && block.contains(&line)
        });
        self.conceals() && !source && !self.active_set(self.anchor).contains(line)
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
    /// landed on a character the line hides. Not after a line offset
    /// (`/pat/+1`): the cursor is then on the start of another line, not on
    /// the hit, and a heading's `#` there is no reason to show its source.
    pub(super) fn reveal_search_hit(&mut self, line_offset: bool) {
        self.revealed = None;
        if self.view || !self.renders_cursor_line() || line_offset {
            return;
        }
        let at = self.buffer.cursor;
        if !self.rests_at(at) {
            let (pane, doc, revision) = (self.focus_pane, self.current(), self.buffer.revision);
            self.revealed = Some(Revealed { pane, doc, line: at.line, revision });
        }
    }

    /// Once per input, and before a key acts: a search's reveal ends when
    /// the cursor leaves its line or the text changes, and in Normal mode
    /// the cursor on a rendered line is moved off a hidden character, onto
    /// the nearest it can rest on, looking forward first: where its caret is
    /// drawn. An undo, a mouse click or a line motion can leave it on one.
    /// Esc out of Insert looks back, as its step back means: `**bold**`
    /// typed and left ends on the d.
    pub(super) fn settle_reveal(&mut self) {
        let here = (self.focus_pane, self.current(), self.buffer.cursor.line, self.buffer.revision);
        if self.revealed.is_some_and(|r| (r.pane, r.doc, r.line, r.revision) != here) {
            self.revealed = None;
        }
        let left_insert = std::mem::replace(&mut self.was_insert, matches!(self.mode, Mode::Insert));
        if matches!(self.mode, Mode::Normal) && !self.view && self.cursor_line_rendered() {
            // The kinds an edit in this input left behind (a macro, `.`).
            self.refresh_blocks();
            self.rest_cursor(&mut None, if left_insert { Toward::Back } else { Toward::Forward }, left_insert);
        }
    }

    /// Outside an input: a file opening, a config reload (which can turn
    /// `reveal` or `conceal` on), a file reloaded from disk, before every
    /// frame. The cursor rests on drawn text in every state, not only after
    /// a key: the first `x` of a session must not take a heading's hidden
    /// `#`. The focused pane keeps the column, as after an input.
    pub(super) fn before_frame(&mut self) {
        let was = self.buffer.cursor;
        self.settle_reveal();
        if self.buffer.cursor != was {
            let (cursor, id) = (self.buffer.cursor, self.focus_pane);
            if let Some(pane) = self.layout.pane_mut(id) {
                pane.cursor = cursor;
            }
            self.needs_redraw = true;
        }
    }

    /// Whether the cursor may stand on `at`: anywhere on a line shown raw;
    /// on a rendered line, only on what is drawn ([`Rests`]), unless the
    /// line has nowhere to rest (a rule, an empty list item), where anywhere
    /// will do. For the current document in edit mode.
    pub(super) fn rests_at(&self, at: Cursor) -> bool {
        self.drawn_at(&mut None, at) == Some(at.col)
    }

    /// Where the cursor rests for `at` ([`Rests::drawn_at`]): itself on a
    /// line shown raw or with nowhere to rest, the start of the inline text
    /// drawn in its place inside one, `None` on a hidden character.
    fn drawn_at(&self, cache: &mut RestsCache, at: Cursor) -> Option<usize> {
        match self.rests(cache, at.line) {
            Some(rests) if at.col < rests.len => rests.drawn_at(at.col),
            _ => Some(at.col),
        }
    }

    /// Where the cursor may rest on `line` while Normal mode renders it:
    /// `None` when it is shown raw, or has nowhere to rest. Read from
    /// `cache` when it holds that line, built into it otherwise.
    fn rests<'c>(&self, cache: &'c mut RestsCache, line: usize) -> Option<&'c Rests> {
        if cache.as_ref().is_none_or(|(l, _)| *l != line) {
            *cache = Some((line, self.build_rests(line)));
        }
        cache.as_ref().and_then(|(_, rests)| rests.as_ref())
    }

    fn build_rests(&self, line: usize) -> Option<Rests> {
        if !self.renders_cursor_line() || self.search_revealed() == Some(line) {
            return None;
        }
        let (source, map) = crate::render::cache::line_conceal(self, line)?;
        let body = map.body_start(&source).unwrap_or(0);
        let chars: Vec<char> = source.chars().collect();
        let rests = Rests { map, len: chars.len(), chars, body };
        (body..rests.len).any(|c| rests.rests_on(c)).then_some(rests)
    }

    /// Move the cursor off a hidden character of its rendered line, onto the
    /// nearest one it can rest on, looking `toward` first. `goal` sets the
    /// column `j` and `k` keep, as a horizontal motion does; a vertical one
    /// keeps its own.
    fn rest_cursor(&mut self, cache: &mut RestsCache, toward: Toward, goal: bool) {
        let at = self.buffer.cursor;
        let Some(rests) = self.rests(cache, at.line) else { return };
        if at.col >= rests.len {
            return;
        }
        let col = match rests.drawn_at(at.col) {
            Some(col) if col == at.col => return,
            // Inside math drawn in its place: on the math.
            Some(col) => col,
            None => {
                let (after, before) = (|| rests.after(at.col, 1), || rests.before(at.col, 1));
                let Some(col) = (match toward {
                    Toward::Forward => after().or_else(before),
                    Toward::Back => before().or_else(after),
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
    /// rest on, the word motions go on past a word that is all hidden (`**`,
    /// a link's `](url)`), and `f`/`F`/`t`/`T` find what is drawn. True when
    /// `m` was handled here; the other motions are made as on raw text, and
    /// [`App::rest_after_move`] then moves the cursor off a hidden character.
    ///
    /// Each line's [`Rests`] is built once per motion, so a count costs as
    /// much as the distance moved, not the count times the line.
    pub(super) fn rendered_move(&mut self, m: Motion, count: usize) -> bool {
        if !matches!(self.mode, Mode::Normal) || self.view || !self.renders_cursor_line() {
            return false;
        }
        if !matches!(m, Motion::Left | Motion::Right | Motion::WordForward { .. } | Motion::WordBack { .. } | Motion::WordEnd { .. } | Motion::FindChar { .. }) {
            return false;
        }
        // The kinds an edit earlier in this input left behind (a macro, `.`):
        // the line is read as it now is, as key by key.
        self.refresh_blocks();
        let mut cache = None;
        // From where the caret is drawn: a cursor still on a hidden character
        // is drawn on the one after it.
        self.rest_cursor(&mut cache, Toward::Forward, false);
        let at = self.buffer.cursor;
        match m {
            Motion::Left | Motion::Right | Motion::FindChar { .. } => {
                let Some(rests) = self.rests(&mut cache, at.line) else { return false };
                // `count` drawn characters on, as far as the line goes; at
                // its end, nowhere, as `l` there.
                let to = match m {
                    Motion::Left => rests.before(at.col, count),
                    Motion::Right => rests.after(at.col, count),
                    Motion::FindChar { target, forward, till } => rests.find(at.col, target, forward, till, count.max(1)),
                    _ => unreachable!(),
                };
                if let Some(col) = to {
                    self.buffer.cursor.set_col(col);
                }
                true
            }
            _ => {
                let to = self.word_move(&mut cache, m, count);
                self.buffer.cursor = Cursor::new(to.0, to.1);
                let toward = if matches!(m, Motion::WordBack { .. }) { Toward::Back } else { Toward::Forward };
                self.rest_cursor(&mut cache, toward, true);
                true
            }
        }
    }

    /// Where `count` word motions `m` from the cursor end on a rendered
    /// line: a step that lands on a hidden word takes another, as many as
    /// the hidden words in a row; a step that cannot move ends the motion
    /// where it is. One inside math drawn in place of its source lands on
    /// what is drawn, its start, unless that is where the word began.
    fn word_move(&self, cache: &mut RestsCache, m: Motion, count: usize) -> (usize, usize) {
        let mut lines = motion::LineChars::new(&self.buffer);
        let mut at = (self.buffer.cursor.line, self.buffer.cursor.col);
        'count: for _ in 0..count.max(1) {
            let start = at;
            loop {
                let to = motion::word_step(&mut lines, m, at.0, at.1);
                if to == at {
                    break 'count;
                }
                at = to;
                let drawn = self.drawn_at(cache, Cursor::new(to.0, to.1));
                if let Some(col) = drawn.filter(|&c| (to.0, c) != start) {
                    at.1 = col;
                    break;
                }
            }
        }
        at
    }

    /// `;` and `,` on a rendered line: whether the find `m` would stay put
    /// there, so the repeat goes on to the next match, as a till's does.
    /// `None` where the line is not rendered: the raw find decides.
    pub(super) fn rendered_find_stays(&self, m: Motion, count: usize) -> Option<bool> {
        let Motion::FindChar { target, forward, till } = m else { return None };
        if !matches!(self.mode, Mode::Normal) || self.view {
            return None;
        }
        let mut cache = None;
        let at = self.buffer.cursor;
        let rests = self.rests(&mut cache, at.line)?;
        Some(rests.find(at.col, target, forward, till, count.max(1)).is_none())
    }

    /// After any other cursor motion in Normal mode: off a hidden character
    /// of a rendered line. `$` looks back (the last character drawn), the
    /// rest forward. A line motion keeps its goal column.
    pub(super) fn rest_after_move(&mut self, m: Motion) {
        if !matches!(self.mode, Mode::Normal) || self.view || !self.renders_cursor_line() {
            return;
        }
        self.refresh_blocks();
        let toward = if m == Motion::LineEnd { Toward::Back } else { Toward::Forward };
        let horizontal = matches!(m, Motion::LineStart | Motion::LineFirstNonBlank);
        self.rest_cursor(&mut None, toward, horizontal);
    }
}
