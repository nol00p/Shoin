//! Motions.
//!
//! A motion resolves to a target `Cursor` plus whether it is inclusive,
//! exclusive, or linewise — which is what operators need to compute a range.

use super::buffer::Buffer;
use super::cursor::Cursor;
use crate::render::layout::{cell_width, cell_width_at, tab_stop};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motion {
    Left,
    Right,
    Up,
    Down,

    WordForward { big: bool },
    WordBack { big: bool },
    WordEnd { big: bool },

    LineStart,
    LineFirstNonBlank,
    LineEnd,

    BufferStart,
    BufferEnd,
    GotoLine(usize),

    ParagraphForward,
    ParagraphBack,

    HalfPageDown,
    HalfPageUp,
    PageDown,
    PageUp,

    ScreenTop,
    ScreenMiddle,
    ScreenBottom,

    /// `f` `F` `t` `T`
    FindChar {
        target: char,
        forward: bool,
        till: bool,
    },

    /// `;` / `,` — the last `f`/`t`, again or reversed. A motion rather than
    /// an action so an operator takes it (`d;`); only the app knows the last
    /// find, so it turns this into a `FindChar` (`App::find_again`).
    RepeatFind { reverse: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MotionKind {
    /// Range excludes the target character (`w`, `0`).
    Exclusive,
    /// Range includes the target character (`e`, `f`).
    Inclusive,
    /// Whole lines (`j`, `G`, `{`).
    Linewise,
}

pub struct MotionResult {
    pub target: Cursor,
    pub kind: MotionKind,
}

pub fn char_class(c: char) -> u8 {
    if c.is_whitespace() {
        0
    } else if c.is_alphanumeric() || c == '_' {
        1
    } else {
        2
    }
}

/// Resolve a motion from the buffer's current cursor, applying `count`.
///
/// Returns `None` if the motion cannot move (e.g. `k` on line 0), which
/// operators treat as a no-op rather than an error; `0` `^` `$` never fail,
/// as Neovim's, and answer where the cursor is when it is already there.
/// `page` is the viewport height, needed by the scrolling motions.
///
/// `operator` is set when the motion is an operator's range (`dw`, `d}`)
/// rather than a cursor move. A few motions then reach where the cursor can
/// never rest: `l` and `}` the line end past the last character, and `w`'s
/// last step stops at the end of its line instead of crossing it.
///
/// `tab` is the tab stop width (`tab_width`): the vertical motions keep the
/// goal as a screen cell, as Vim does, so `j` from the `x` of `a\tx` lands on
/// the char drawn above or below it, not on the third char.
pub fn resolve(
    buffer: &Buffer,
    motion: Motion,
    count: usize,
    page: usize,
    operator: bool,
    tab: usize,
) -> Option<MotionResult> {
    let count = count.max(1);
    let cur = buffer.cursor;
    let last_line = buffer.last_line();

    use Motion::*;
    use MotionKind::*;

    let (target, kind) = match motion {
        Left => {
            if cur.col == 0 {
                return None;
            }
            (Cursor::new(cur.line, cur.col.saturating_sub(count)), Exclusive)
        }
        Right => {
            // `dl` on the last character takes it: the range runs to the line
            // end, a column the cursor itself never rests on.
            let len = buffer.line_len(cur.line);
            let max = if operator { len } else { len.saturating_sub(1) };
            if len == 0 || cur.col >= max {
                return None;
            }
            (Cursor::new(cur.line, cur.col.saturating_add(count).min(max)), Exclusive)
        }
        Up => {
            if cur.line == 0 {
                return None;
            }
            let line = cur.line.saturating_sub(count);
            let mut c = cur;
            c.line = line;
            c.col = cur.goal_col.min(buffer.line_len(line).saturating_sub(1));
            (c, Linewise)
        }
        Down => {
            if cur.line >= last_line {
                return None;
            }
            let line = cur.line.saturating_add(count).min(last_line);
            let mut c = cur;
            c.line = line;
            c.col = cur.goal_col.min(buffer.line_len(line).saturating_sub(1));
            (c, Linewise)
        }

        LineStart => (Cursor::new(cur.line, 0), Exclusive),
        LineFirstNonBlank => {
            let text = buffer.line_text(cur.line);
            let col = text.chars().take_while(|c| c.is_whitespace()).count();
            (Cursor::new(cur.line, col), Exclusive)
        }
        LineEnd => {
            // `3$` is the end of the line two below, as in vim. The count
            // reached here and was dropped, so every `N$` acted as `$`.
            let line = cur.line.saturating_add(count - 1).min(last_line);
            let len = buffer.line_len(line);
            (Cursor::new(line, len.saturating_sub(1)), Inclusive)
        }

        BufferStart => (Cursor::new(0, 0), Linewise),
        BufferEnd => (Cursor::new(last_line, 0), Linewise),
        GotoLine(n) => (Cursor::new(n.min(last_line), 0), Linewise),

        WordForward { big } => {
            let mut line = cur.line;
            let mut col = cur.col;
            let mut lines = LineChars::new(buffer);
            for i in 0..count {
                let last_step = operator && i + 1 == count;
                (line, col) = word_forward(&mut lines, line, col, big, last_line, last_step);
            }
            (Cursor::new(line, col), Exclusive)
        }
        WordBack { big } => {
            let mut line = cur.line;
            let mut col = cur.col;
            let mut lines = LineChars::new(buffer);
            for _ in 0..count {
                let (l, c) = word_back(&mut lines, line, col, big);
                line = l;
                col = c;
            }
            (Cursor::new(line, col), Exclusive)
        }

        WordEnd { big } => {
            let mut line = cur.line;
            let mut col = cur.col;
            let mut lines = LineChars::new(buffer);
            for _ in 0..count {
                let (l, c) = word_end(&mut lines, line, col, big, last_line);
                line = l;
                col = c;
            }
            // Inclusive: `de` deletes through the last char of the word.
            (Cursor::new(line, col), Inclusive)
        }

        // `}` and `{` are exclusive, as in vim: `d}` stops before the blank
        // line it lands on. With no blank line left, `}` runs to the end of
        // the last line.
        ParagraphForward => {
            let mut line = cur.line;
            for _ in 0..count {
                line = (line + 1).min(last_line);
                while line < last_line && !buffer.line_text(line).trim().is_empty() {
                    line += 1;
                }
            }
            let col = if buffer.line_text(line).trim().is_empty() {
                0
            } else if operator {
                buffer.line_len(line)
            } else {
                buffer.line_len(line).saturating_sub(1)
            };
            (Cursor::new(line, col), Exclusive)
        }
        ParagraphBack => {
            let mut line = cur.line;
            for _ in 0..count {
                line = line.saturating_sub(1);
                while line > 0 && !buffer.line_text(line).trim().is_empty() {
                    line -= 1;
                }
            }
            (Cursor::new(line, 0), Exclusive)
        }

        HalfPageDown => {
            let line = (cur.line + page / 2).min(last_line);
            (Cursor::new(line, cur.goal_col), Linewise)
        }
        HalfPageUp => {
            let line = cur.line.saturating_sub(page / 2);
            (Cursor::new(line, cur.goal_col), Linewise)
        }
        PageDown => {
            let line = (cur.line + page).min(last_line);
            (Cursor::new(line, cur.goal_col), Linewise)
        }
        PageUp => {
            let line = cur.line.saturating_sub(page);
            (Cursor::new(line, cur.goal_col), Linewise)
        }

        FindChar {
            target,
            forward,
            till,
        } => {
            let text: Vec<char> = buffer.line_text(cur.line).chars().collect();
            // `3fx` is the THIRD x, not the first: a count multiplies a find
            // the way it multiplies a word motion. `Pending` collects it and
            // `repeat_find` passes it on, and it was dropped here.
            let nth = count - 1;
            let found = if forward {
                (cur.col + 1..text.len())
                    .filter(|&i| text[i] == target)
                    .nth(nth)
            } else {
                (0..cur.col)
                    .rev()
                    .filter(|&i| text[i] == target)
                    .nth(nth)
            }?;
            let col = if till {
                if forward {
                    found.saturating_sub(1)
                } else {
                    found + 1
                }
            } else {
                found
            };
            // A `t` or `T` to the very next character stays put, and as a
            // plain motion that is no move at all. Under an operator it still
            // answers: forward with the character under the cursor (`dt)` on
            // the `a` of `(a)` is `()`), backward with an empty range, which
            // `c` still turns into Insert (`cT(`).
            if operator && col == cur.col {
                let target = Cursor::new(cur.line, col);
                let kind = if forward { Inclusive } else { Exclusive };
                return Some(MotionResult { target, kind });
            }
            // `f` and `t` are inclusive; `F` and `T` are exclusive, so the
            // character under the cursor is not part of the range (vim's
            // `:help F`): `dFx` keeps it.
            (Cursor::new(cur.line, col), if forward { Inclusive } else { Exclusive })
        }

        // Deliberately unanswerable here: `H`/`M`/`L` are about the VIEWPORT,
        // which this module cannot see. `App::resolve_screen_motion` turns them
        // into a `GotoLine` before a motion is ever asked for one.
        ScreenTop | ScreenMiddle | ScreenBottom => return None,
        // The same for `;`/`,`: the last find lives in the app.
        RepeatFind { .. } => return None,
    };

    let mut target = target;
    // Vertical motions keep the goal column, and so do the line jumps, as
    // Neovim's 'nostartofline' (its default) has them: `G`, `gg`, `42G`, and
    // through them `:42` and `H` `M` `L`. `$` makes it the line end
    // ([`Cursor::LINE_END`]). Everything else resets it.
    match motion {
        Up | Down | HalfPageDown | HalfPageUp | PageDown | PageUp | BufferStart | BufferEnd | GotoLine(_) => {
            let cells = goal_cells(buffer, cur, tab);
            target.col = col_at_cells(buffer, target.line, cells, tab);
            target.goal_col = cur.goal_col;
            target.goal_cells = Some(cells);
        }
        // `$` goes on to the end of each line `j` or `k` lands on.
        LineEnd => {
            target.goal_col = Cursor::LINE_END;
            target.goal_cells = Some(Cursor::LINE_END);
        }
        _ => {
            target.goal_col = target.col;
            target.goal_cells = None;
        }
    }

    // Position only: `Cursor`'s equality also compares the hidden goal column.
    // A linewise operator range that stays put still covers its line, so
    // `dgg` on the first line deletes it. `0` `^` `$` cannot fail, as
    // Neovim's: where the cursor already is they still set the goal, so `$`
    // on `x` goes on to the end of the next line, and `0` there forgets it.
    // Under an operator `$` still covers the last character (`d$` on it),
    // when the line has one.
    let never_fails = match motion {
        LineStart | LineFirstNonBlank => !operator,
        LineEnd => !operator || buffer.line_len(target.line) > 0,
        _ => false,
    };
    if (target.line, target.col) == (cur.line, cur.col) && !(operator && kind == Linewise) && !never_fails {
        return None;
    }
    Some(MotionResult { target, kind })
}

/// The screen cell `cur`'s goal column names: measured once, on the line
/// the goal was set on, then carried from line to line in `goal_cells`.
/// The walk reads the rope only as far as the goal, so `j` on a long line
/// stays cheap.
///
/// A goal set on a tab is its LAST cell, where Normal mode draws the
/// cursor, as Neovim has it: `0` onto `\tx` and then `j` lands under the
/// tab's end. Insert mode's cursor stands before the tab, so its Up and
/// Down seed the goal with [`goal_start_cells`] instead.
pub fn goal_cells(buffer: &Buffer, cur: Cursor, tab: usize) -> usize {
    cur.goal_cells.unwrap_or_else(|| {
        let start = goal_start_cells(buffer, cur, tab);
        let line = cur.line.min(buffer.last_line());
        let on_tab = cur.goal_col < buffer.line_len(line) && buffer.rope.line(line).char(cur.goal_col) == '\t';
        if on_tab {
            start + tab_stop(start, tab).saturating_sub(1)
        } else {
            start
        }
    })
}

/// The first screen cell of the character at `cur`'s goal column, on
/// `cur`'s line: the cells drawn before it, each tab reaching its stop.
pub fn goal_start_cells(buffer: &Buffer, cur: Cursor, tab: usize) -> usize {
    let len = buffer.line_len(cur.line);
    let upto = cur.goal_col.min(len);
    let past = cur.goal_col - upto; // a goal past the line's end
    let line = buffer.rope.line(cur.line.min(buffer.last_line()));
    line.chars().take(upto).fold(0, |at, c| at + cell_width_at(c, at, tab)).saturating_add(past)
}

/// The column on `line` drawn at screen cell `cells`, a tab or a wide
/// character taking each cell it covers, clamped to the line's last
/// character: where `j` and `k` land for that goal.
///
/// A character drawn in no cells of its own (a combining mark, a joiner)
/// belongs to the one before it, as Neovim's grapheme does, so the clamp
/// lands on that base. Inside the line the walk already stops on the base,
/// the first character to reach the goal's cell.
pub fn col_at_cells(buffer: &Buffer, line: usize, cells: usize, tab: usize) -> usize {
    let len = buffer.line_len(line);
    let text = buffer.rope.line(line.min(buffer.last_line()));
    let mut at = 0usize;
    let col = text
        .chars()
        .take(len)
        .position(|c| {
            at += cell_width_at(c, at, tab);
            cells < at
        })
        .unwrap_or(len);
    let mut col = col.min(len.saturating_sub(1));
    while col > 0 && cell_width(text.char(col), tab) == 0 {
        col -= 1;
    }
    col
}

/// Whether screen cell `cells` is past the last character of `line`: on its
/// line break, where a goal there puts Visual mode's cursor, as Neovim's
/// (`v$`, and `j` from a long line onto a shorter one).
pub fn past_line_end(buffer: &Buffer, line: usize, cells: usize, tab: usize) -> bool {
    if cells == Cursor::LINE_END {
        return true;
    }
    let len = buffer.line_len(line);
    let text = buffer.rope.line(line.min(buffer.last_line()));
    let width = text.chars().take(len).fold(0, |at, c| at + cell_width_at(c, at, tab));
    cells >= width
}

/// `cw` on a word: `e`, except that a cursor already on a word's last
/// character counts as there — vim's `end_word` with `stop` set — so `cw` on
/// the `a` of `a b` changes only `a`. Inclusive, and never `None`: at worst
/// the range is the character under the cursor.
pub fn change_word_end(buffer: &Buffer, count: usize, big: bool) -> Cursor {
    let cur = buffer.cursor;
    let last_line = buffer.last_line();
    let chars: Vec<char> = buffer.line_text(cur.line).chars().collect();
    let at_end = match (chars.get(cur.col), chars.get(cur.col + 1)) {
        (Some(&c), Some(&next)) => class_of(next, big) != class_of(c, big),
        _ => true,
    };
    let (mut line, mut col) = (cur.line, cur.col);
    let mut lines = LineChars::new(buffer);
    for _ in usize::from(at_end)..count.max(1) {
        (line, col) = word_end(&mut lines, line, col, big, last_line);
    }
    Cursor::new(line, col)
}

/// One `w` step. With `stop_at_eol` — the last step of an operator's `w` —
/// it never crosses a line break: it stops on the line end (`col == len`)
/// instead, so `dw` on a line's last word keeps the newline. From an empty
/// line it still steps to the start of the next, as vim's `fwd_word` does.
fn word_forward(
    lines: &mut LineChars,
    line: usize,
    mut col: usize,
    big: bool,
    last_line: usize,
    stop_at_eol: bool,
) -> (usize, usize) {
    let chars = lines.get(line);
    if col < chars.len() {
        // Step off the current run, then over the blanks after it.
        let start = class_of(chars[col], big);
        while col < chars.len() && class_of(chars[col], big) == start {
            col += 1;
        }
        while col < chars.len() && chars[col].is_whitespace() {
            col += 1;
        }
        if col < chars.len() {
            return (line, col);
        }
        if stop_at_eol {
            return (line, chars.len());
        }
        if line == last_line {
            return (line, chars.len().saturating_sub(1));
        }
    } else if line == last_line {
        return (line, col);
    } else if stop_at_eol {
        return (line + 1, 0);
    }
    // On to the first word below. An empty line counts as a word; a line of
    // nothing but blanks does not.
    let mut line = line;
    loop {
        line += 1;
        let next = lines.get(line);
        if next.is_empty() {
            return (line, 0);
        }
        if let Some(first) = next.iter().position(|c| !c.is_whitespace()) {
            return (line, first);
        }
        if line == last_line {
            return (line, next.len() - 1);
        }
    }
}

/// One line's characters at a time, kept while the steps of a motion stay on
/// it: `500w` over a 200 KB paragraph reads it once, not once a word.
pub struct LineChars<'a> {
    buffer: &'a Buffer,
    line: Option<usize>,
    chars: Vec<char>,
}

impl<'a> LineChars<'a> {
    pub fn new(buffer: &'a Buffer) -> Self {
        LineChars { buffer, line: None, chars: Vec::new() }
    }

    /// `line`'s characters, without its line break.
    pub fn get(&mut self, line: usize) -> &[char] {
        if self.line != Some(line) {
            self.chars.clear();
            self.chars.extend(self.buffer.line_text(line).chars());
            self.line = Some(line);
        }
        &self.chars
    }
}

/// One step of a cursor's word motion (`w`, `b`, `e` and their big forms)
/// from `(line, col)`, as [`resolve`] takes it with a count of 1 outside an
/// operator, reading the lines through `lines`. Any other motion stays put.
pub fn word_step(lines: &mut LineChars, m: Motion, line: usize, col: usize) -> (usize, usize) {
    let last_line = lines.buffer.last_line();
    match m {
        Motion::WordForward { big } => word_forward(lines, line, col, big, last_line, false),
        Motion::WordBack { big } => word_back(lines, line, col, big),
        Motion::WordEnd { big } => word_end(lines, line, col, big, last_line),
        _ => (line, col),
    }
}

fn class_of(c: char, big: bool) -> u8 {
    if big {
        if c.is_whitespace() {
            0
        } else {
            1
        }
    } else {
        char_class(c)
    }
}

/// `e` / `E`: land on the last character of the current or next word.
fn word_end(
    lines: &mut LineChars,
    mut line: usize,
    mut col: usize,
    big: bool,
    last_line: usize,
) -> (usize, usize) {
    let mut chars = lines.get(line);

    // Step one char forward, crossing a line boundary if needed.
    if col + 1 < chars.len() {
        col += 1;
    } else if line < last_line {
        line += 1;
        col = 0;
        chars = lines.get(line);
    } else {
        return (line, chars.len().saturating_sub(1));
    }

    // Skip whitespace (and blank lines) to the start of the next word.
    loop {
        while col < chars.len() && chars[col].is_whitespace() {
            col += 1;
        }
        if col < chars.len() {
            break;
        }
        if line < last_line {
            line += 1;
            col = 0;
            chars = lines.get(line);
        } else {
            return (line, chars.len().saturating_sub(1));
        }
    }

    // Run to the last char of this word.
    let cls = class_of(chars[col], big);
    while col + 1 < chars.len() && class_of(chars[col + 1], big) == cls {
        col += 1;
    }
    (line, col)
}

fn word_back(lines: &mut LineChars, mut line: usize, mut col: usize, big: bool) -> (usize, usize) {
    if col == 0 {
        if line == 0 {
            return (0, 0);
        }
        line -= 1;
        col = lines.buffer.line_len(line);
    }
    let chars = lines.get(line);
    if chars.is_empty() {
        return (line, 0);
    }
    col = col.min(chars.len());

    // Skip whitespace to the left.
    while col > 0 && chars[col - 1].is_whitespace() {
        col -= 1;
    }
    if col == 0 {
        return (line, 0);
    }
    let cls = if big {
        1
    } else {
        char_class(chars[col - 1])
    };
    while col > 0 {
        let c = chars[col - 1];
        let this = if big {
            if c.is_whitespace() {
                0
            } else {
                1
            }
        } else {
            char_class(c)
        };
        if this != cls {
            break;
        }
        col -= 1;
    }
    (line, col)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ropey::Rope;

    fn buf(text: &str, line: usize, col: usize) -> Buffer {
        let mut b = Buffer::empty();
        b.rope = Rope::from_str(text);
        b.cursor = Cursor::new(line, col);
        b
    }

    /// Resolve and report `(line, col)`, or `None` when the motion cannot move.
    fn go(b: &Buffer, m: Motion, count: usize) -> Option<(usize, usize)> {
        resolve(b, m, count, 10, false, 4).map(|r| (r.target.line, r.target.col))
    }

    fn kind(b: &Buffer, m: Motion) -> MotionKind {
        resolve(b, m, 1, 10, false, 4).expect("a motion").kind
    }

    #[test]
    fn word_motions_cross_lines_and_classes() {
        let b = buf("foo bar.baz\nnext line\n", 0, 0);
        assert_eq!(go(&b, Motion::WordForward { big: false }, 1), Some((0, 4)));
        // `.` is its own class, so `w` stops on it; `W` runs past it.
        assert_eq!(go(&b, Motion::WordForward { big: false }, 2), Some((0, 7)));
        // `W` ignores the `.`, so `bar.baz` is one big word.
        assert_eq!(go(&b, Motion::WordForward { big: true }, 1), Some((0, 4)));
        assert_eq!(go(&b, Motion::WordForward { big: true }, 2), Some((1, 0)));

        let b = buf("foo bar\nnext\n", 0, 5);
        assert_eq!(go(&b, Motion::WordBack { big: false }, 1), Some((0, 4)));
        assert_eq!(go(&b, Motion::WordBack { big: false }, 2), Some((0, 0)));

        // `e` lands ON the last character, which is why it is inclusive.
        let b = buf("foo bar\n", 0, 0);
        assert_eq!(go(&b, Motion::WordEnd { big: false }, 1), Some((0, 2)));
        assert_eq!(kind(&b, Motion::WordEnd { big: false }), MotionKind::Inclusive);
    }

    #[test]
    fn line_motions_land_where_vim_puts_them() {
        let b = buf("    indented text\n", 0, 10);
        assert_eq!(go(&b, Motion::LineStart, 1), Some((0, 0)));
        assert_eq!(go(&b, Motion::LineFirstNonBlank, 1), Some((0, 4)));
        // `$` is the last character, not one past it.
        assert_eq!(go(&b, Motion::LineEnd, 1), Some((0, 16)));
        assert_eq!(kind(&b, Motion::LineEnd), MotionKind::Inclusive);

        // An empty line has nowhere to go, but `$` cannot fail: it answers
        // where the cursor is, to set the goal, as Neovim's.
        let b = buf("\nx\n", 0, 0);
        assert_eq!(go(&b, Motion::LineEnd, 1), Some((0, 0)));
    }

    /// A count multiplies a find: `3fx` is the THIRD x on the line.
    #[test]
    fn a_count_multiplies_a_character_find() {
        let b = buf("axbxcxd\n", 0, 0);
        let f = |n| {
            go(
                &b,
                Motion::FindChar { target: 'x', forward: true, till: false },
                n,
            )
        };
        assert_eq!(f(1), Some((0, 1)));
        assert_eq!(f(2), Some((0, 3)));
        assert_eq!(f(3), Some((0, 5)));
        assert_eq!(f(4), None, "there is no fourth x");

        // Backwards, and `t` stopping one short in each direction.
        let b = buf("axbxcxd\n", 0, 6);
        let back = |n, till| {
            go(
                &b,
                Motion::FindChar { target: 'x', forward: false, till },
                n,
            )
        };
        assert_eq!(back(1, false), Some((0, 5)));
        assert_eq!(back(2, false), Some((0, 3)));
        assert_eq!(back(2, true), Some((0, 4)), "`T` stops one past it");

        let b = buf("axbxcxd\n", 0, 0);
        assert_eq!(
            go(&b, Motion::FindChar { target: 'x', forward: true, till: true }, 2),
            Some((0, 2)),
            "`2tx` stops before the second x"
        );
    }

    /// A count multiplies `$` too: `3$` is the end of the second line below.
    #[test]
    fn a_count_multiplies_the_end_of_line() {
        let b = buf("one\ntwo two\nthree\n", 0, 0);
        assert_eq!(go(&b, Motion::LineEnd, 1), Some((0, 2)));
        assert_eq!(go(&b, Motion::LineEnd, 2), Some((1, 6)));
        // Clamped to the last line — `three`, not the empty string ropey
        // counts after the trailing newline.
        assert_eq!(go(&b, Motion::LineEnd, 9), Some((2, 4)));
        assert_eq!(go(&b, Motion::LineEnd, 3), Some((2, 4)));
    }

    #[test]
    fn vertical_motions_keep_the_goal_column() {
        let b = buf("a long first line\nshort\nanother long line\n", 0, 15);
        // Down onto a short line clamps, but the GOAL is remembered.
        let r = resolve(&b, Motion::Down, 1, 10, false, 4).unwrap();
        assert_eq!((r.target.line, r.target.col), (1, 4));
        assert_eq!(r.target.goal_col, 15, "the goal survives the clamp");
        assert_eq!(r.kind, MotionKind::Linewise);

        // Two lines down it can be honoured again.
        let mut b2 = buf("a long first line\nshort\nanother long line\n", 1, 4);
        b2.cursor.goal_col = 15;
        assert_eq!(go(&b2, Motion::Down, 1), Some((2, 15)));
    }

    /// `G`, `gg` and `42G` keep the goal as `j` and `k` do, Neovim's
    /// 'nostartofline': clamped to a short line, and still the goal after.
    #[test]
    fn line_jumps_keep_the_goal_column() {
        let text = "a long first line\nshort\nanother long line\n";
        let mut b = buf(text, 0, 15);
        let r = resolve(&b, Motion::GotoLine(1), 1, 10, false, 4).unwrap();
        assert_eq!((r.target.line, r.target.col, r.target.goal_col), (1, 4, 15));
        b.cursor = r.target;
        assert_eq!(go(&b, Motion::BufferEnd, 1), Some((2, 15)), "the goal comes back");
        assert_eq!(go(&b, Motion::BufferStart, 1), Some((0, 15)));
        // Across a wide character, by screen cell: cell 4 is `語`'s first.
        let b = buf("日本語です\nabcdefgh\n", 1, 4);
        assert_eq!(go(&b, Motion::BufferStart, 1), Some((0, 2)));
    }

    /// `j` and `k` keep the screen cell, a tab counting the cells to its stop:
    /// from the `x` of `\tx` they land on the char drawn above or below it,
    /// and any cell of a tab lands on the tab.
    #[test]
    fn vertical_motions_keep_the_screen_cell_across_tabs() {
        let text = "\tx\nabcdefghij\n\t\tz\n";
        let step = |b: &mut Buffer, m: Motion, tab: usize| {
            let r = resolve(b, m, 1, 10, false, tab).unwrap();
            b.cursor = r.target;
            (r.target.line, r.target.col)
        };
        for (tab, below) in [(2, 2), (4, 4), (8, 8)] {
            let mut b = buf(text, 0, 1); // on the `x`
            assert_eq!(step(&mut b, Motion::Down, tab), (1, below), "tab {tab}");
            // On to the line of two tabs: the `x`'s cell is the second's first.
            assert_eq!(step(&mut b, Motion::Down, tab), (2, 1), "tab {tab}");
            assert_eq!(step(&mut b, Motion::Up, tab), (1, below), "the goal is kept");
            assert_eq!(step(&mut b, Motion::Up, tab), (0, 1), "and back on the `x`");
        }
        // From a char drawn inside a tab's cells, onto the tab.
        let mut b = buf(text, 1, 2);
        assert_eq!(step(&mut b, Motion::Up, 4), (0, 0));
    }

    #[test]
    fn edges_return_none_rather_than_moving_nowhere() {
        let b = buf("one\ntwo\n", 0, 0);
        assert_eq!(go(&b, Motion::Up, 1), None, "no line above the first");
        assert_eq!(go(&b, Motion::Left, 1), None);
        assert_eq!(go(&b, Motion::LineStart, 1), Some((0, 0)), "already there, but `0` cannot fail");

        // The trailing newline ends `two`; it does not open a line below it,
        // so `two` is the last line, as in vim.
        let b = buf("one\ntwo\n", 1, 2);
        assert_eq!(go(&b, Motion::Down, 1), None, "nothing below the last line");
        assert_eq!(go(&b, Motion::Right, 1), None, "col 2 is the last char of `two`");

        // `H`/`M`/`L` need a viewport this module cannot see.
        assert_eq!(go(&b, Motion::ScreenTop, 1), None);
    }

    #[test]
    fn buffer_and_paragraph_motions_are_linewise() {
        let b = buf("one\n\ntwo\nthree\n\nfour\n", 0, 0);
        assert_eq!(kind(&b, Motion::BufferEnd), MotionKind::Linewise);
        assert_eq!(go(&b, Motion::ParagraphForward, 1), Some((1, 0)));
        assert_eq!(go(&b, Motion::ParagraphForward, 2), Some((4, 0)));

        let b = buf("one\n\ntwo\nthree\n\nfour\n", 5, 0);
        assert_eq!(go(&b, Motion::ParagraphBack, 1), Some((4, 0)));
        assert_eq!(go(&b, Motion::GotoLine(2), 1), Some((2, 0)));
        assert_eq!(go(&b, Motion::GotoLine(999), 1), None, "clamped to `four`, already here");
    }

    /// `G` lands on the last line of text, not on the empty string ropey
    /// counts after a trailing newline — and a file without one, or an empty
    /// one, still has its last line where it was.
    #[test]
    fn buffer_end_is_the_last_line_of_text() {
        let b = buf("one\ntwo\n", 0, 0);
        assert_eq!(go(&b, Motion::BufferEnd, 1), Some((1, 0)));
        assert_eq!(go(&b, Motion::GotoLine(99), 1), Some((1, 0)), "`99G` clamps there too");
        assert_eq!(go(&b, Motion::Down, 5), Some((1, 0)), "`5j` stops on it");
        assert_eq!(go(&b, Motion::PageDown, 1), Some((1, 0)));
        assert_eq!(go(&b, Motion::ParagraphForward, 1), Some((1, 2)), "`}}` ends on `two`");

        let b = buf("one\ntwo", 0, 0);
        assert_eq!(go(&b, Motion::BufferEnd, 1), Some((1, 0)), "no trailing newline");
        let b = buf("one\n\n", 0, 0);
        assert_eq!(go(&b, Motion::BufferEnd, 1), Some((1, 0)), "a real empty last line");
        // One line: already on the last line, so `G` stays put.
        let b = buf("", 0, 0);
        assert_eq!(go(&b, Motion::BufferEnd, 1), None, "an empty file");
        let b = buf("\n", 0, 0);
        assert_eq!(go(&b, Motion::BufferEnd, 1), None, "a lone newline is one line");
    }

    #[test]
    fn char_classes_separate_words_punctuation_and_space() {
        assert_eq!(char_class(' '), 0);
        assert_eq!(char_class('\t'), 0);
        assert_eq!(char_class('a'), 1);
        assert_eq!(char_class('_'), 1);
        assert_eq!(char_class('7'), 1);
        assert_eq!(char_class('é'), 1, "letters outside ASCII are still letters");
        assert_eq!(char_class('.'), 2);
    }
}
