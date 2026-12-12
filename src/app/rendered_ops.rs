//! Operators on a line drawn rendered: they act on what is seen, and the
//! hidden markers follow the text ([`crate::text::markers`]).
//!
//! Only while the cursor's line is rendered in edit mode
//! ([`App::operators_see_rendered`]: Normal mode with `reveal = "insert"`).
//! With `reveal = "cursor"`, in Insert and in the Visual modes, which show
//! the source, every operator acts on the source as it always did, and so
//! does a yank in read-only mode. Linewise operators (`dd`, `yy`,
//! `>>`) are the same either way: a whole line has no marker to keep.

use std::ops::Range;

use super::*;
use crate::render::conceal::{Conceal, ConcealCtx, ConcealMap};
use crate::render::markdown::block::Open;
use crate::render::markdown::inline::{self, InlineSpan};
use crate::render::tex::TexCont;
use crate::text::buffer::Syntax;
use crate::text::markers::{self, Marks, Span};

/// The markers a change kept around the text it replaced (`cw` on a bold
/// word keeps its `**`), with typing going between them. If the insert
/// session ends with nothing typed, they are taken back, so no empty
/// `****` is left.
#[derive(Clone, Debug)]
pub(super) struct KeptPair {
    /// Char index where typing goes: the opening markers end here.
    at: usize,
    spans: Vec<Span>,
    empty: ropey::Rope,
}

struct ProjectedLine {
    cols: Vec<usize>,
    len: usize,
}

struct OperatorView {
    buffer: Buffer,
    first: usize,
    lines: Vec<ProjectedLine>,
}

impl OperatorView {
    fn source(&self, at: Cursor) -> Cursor {
        let line = &self.lines[at.line];
        Cursor::new(self.first + at.line, line.cols.get(at.col).copied().unwrap_or(line.len))
    }
}

impl App {
    /// Whether operators act on the cursor's line as it is drawn: it is
    /// rendered, in edit mode.
    pub(super) fn operators_see_rendered(&self) -> bool {
        !self.view && self.cursor_line_rendered()
    }

    /// What `line` hides when drawn rendered, as the renderer draws it:
    /// its inline spans, its structure (a heading's `## `, a list marker,
    /// a quote bar, and the blanks after them, as far as
    /// `ConcealMap::body_start`) and the text drawn as something else
    /// (inline math). `None` when the line shows its source.
    pub(super) fn line_markers(&mut self, line: usize) -> Option<Marks> {
        if !self.line_rendered(line) {
            return None;
        }
        self.refresh_blocks();
        let source = self.buffer.line_text(line);
        let block = match self.blocks.kinds.get(line) {
            Some(BlockKind::Table) if !self.config.markdown.tables => BlockKind::Paragraph,
            Some(kind) => kind.clone(),
            None => BlockKind::Paragraph,
        };
        // As `render::cache::build` reads a line.
        let is_tex = self.buffer.syntax == Syntax::Tex;
        let inline: Vec<InlineSpan> = if is_tex {
            if block == BlockKind::MathBlock {
                Vec::new()
            } else {
                let entering = match self.blocks.carry.get(line).map(|c| &c.open) {
                    Some(Open::Tex(cont)) => *cont,
                    _ => TexCont::None,
                };
                crate::render::tex::math_spans(&source, entering)
            }
        } else if block.allows_inline() {
            inline::scan_styled(&source, &self.config.markdown)
        } else {
            Vec::new()
        };
        let conceal_as = if is_tex { &BlockKind::Paragraph } else { &block };
        let map = ConcealMap::build(
            &source,
            conceal_as,
            &inline,
            &ConcealCtx {
                glyphs: &self.config.glyphs,
                theme: &self.theme,
                measure: 80,
                tab_width: self.config.editor.tab_width,
            },
        );
        let mut spans: Vec<Span> = inline.iter().map(|s| Span::new(s.outer.clone(), s.inner.clone())).collect();
        spans.sort_by_key(|s| (s.outer.start, std::cmp::Reverse(s.outer.end)));
        let mut marks = Marks::default();
        if let Some(body) = map.body_start(&source) {
            marks.keep.push(0..body);
        }
        let mut covered = 0;
        let mut spans_in_order = spans.iter().peekable();
        for op in &map.ops {
            let r = op.range().clone();
            while spans_in_order.peek().is_some_and(|s| s.outer.start <= r.start) {
                covered = covered.max(spans_in_order.next().unwrap().outer.end);
            }
            if r.end <= covered {
                if let Conceal::Replace { text, .. } = op {
                    if let Some(glyph) = text.chars().next() {
                        marks.glyphs.insert(r.start, glyph);
                    }
                    marks.atoms.push(r);
                }
            } else {
                marks.keep.push(r);
            }
        }
        marks.spans = spans;
        Some(marks)
    }

    /// The columns of `line` that are seen, in order; `None` when the line
    /// shows its source.
    fn visible_cols(&mut self, line: usize) -> Option<Vec<usize>> {
        let marks = self.line_markers(line)?;
        let len = self.buffer.line_len(line);
        Some(markers::visible(&marks, 0..len))
    }

    /// `col` of `line`, or the nearest seen column when it is hidden: the
    /// next one, or the last when none follows.
    pub(super) fn seen_col(&mut self, line: usize, col: usize) -> usize {
        let Some(cols) = self.visible_cols(line) else { return col };
        cols.iter().copied().find(|&c| c >= col).or(cols.last().copied()).unwrap_or(col)
    }

    /// Put the cursor on a seen column of its line.
    fn settle_on_seen(&mut self) {
        let c = self.buffer.cursor;
        let col = self.seen_col(c.line, c.col);
        if col != c.col {
            self.buffer.cursor = Cursor::new(c.line, col);
        }
    }

    /// `operate_charwise` on a rendered line, over the char range
    /// `start..end`: true when it did the work. Deletes, changes, yanks and
    /// case changes act on the text seen, and the markers follow it.
    pub(super) fn operate_rendered(&mut self, op: Operator, start: usize, end: usize) -> bool {
        if !self.operators_see_rendered() || start >= end {
            return false;
        }
        let change = op == Operator::Change;
        let rope_len = self.buffer.rope.len_chars();
        let end = end.min(rope_len);
        let l1 = self.buffer.rope.char_to_line(start);
        let l2 = self.buffer.rope.char_to_line(end);
        let mut delete: Vec<Range<usize>> = Vec::new();
        let mut left = Vec::new();
        let mut offset = 0;
        let mut seen: Vec<Range<usize>> = Vec::new();
        let mut recased = Vec::new();
        let mut text = String::new();
        for line in l1..=l2 {
            let base = self.buffer.rope.line_to_char(line);
            let len = self.buffer.line_len(line);
            let from = start.saturating_sub(base).min(len);
            let to = (end - base).min(len);
            let chars: Vec<char> = self.buffer.line_text(line).chars().collect();
            let mut marks = self.line_markers(line).unwrap_or_default();
            // A later line's start joins the first line's text: its
            // structure goes with it.
            if line != l1 {
                marks.keep.clear();
            }
            // Case changes touch visible text, leaving replacement atoms alone.
            if matches!(op, Operator::Lowercase | Operator::Uppercase | Operator::ToggleCase) {
                let mut widths = vec![1; len];
                let mut mapped = String::new();
                for c in markers::visible(&marks, from..to) {
                    if marks.glyphs.contains_key(&c) { continue; }
                    mapped.clear();
                    writer::recase_char(op, chars[c], &mut mapped);
                    widths[c] = mapped.chars().count();
                    let end = c + 1;
                    match seen.last_mut() {
                        Some(last) if last.end == c + base => last.end = end + base,
                        _ => seen.push(c + base..end + base),
                    }
                }
                let mut offsets = vec![0];
                for width in widths {
                    offsets.push(offsets.last().unwrap() + width);
                }
                let spans = marks.spans.iter().map(|s| s.mapped(|i| offsets[i])).collect();
                recased.push((line, spans));
                continue;
            }
            let cut = markers::cut(&chars, &marks, from..to, change && line == l1);
            delete.extend(cut.delete.iter().map(|r| r.start + base..r.end + base));
            left.extend(cut.left.iter().map(|s| s.mapped(|i| offset + i)));
            offset += len - cut.delete.iter().map(Range::len).sum::<usize>();
            if let Some((fixed, _)) = self.checked_edit(&cut.text, cut.taken, 0) {
                text.push_str(&fixed);
            } else {
                text.push_str(&cut.text);
            }
            // The line break, when the range runs past it.
            let break_end = end.min(self.buffer.rope.line_to_char(line + 1));
            if base + len < break_end {
                delete.push(base + len..break_end);
                text.extend(self.buffer.rope.slice(base + len..break_end).chars());
            }
        }
        let lo = self.idx_to_cursor(start);
        match op {
            Operator::Yank => {
                self.store_register(text, false, false);
                self.buffer.cursor = lo;
                self.settle_on_seen();
            }
            Operator::Delete | Operator::Change => {
                if delete.is_empty() {
                    // Markers only: nothing seen to take.
                    if change {
                        self.change_nothing(lo, false);
                        self.rendered_change = true;
                    } else {
                        self.buffer.record_unchanged(lo, false);
                        self.buffer.cursor = lo;
                        self.settle_on_seen();
                    }
                    return true;
                }
                let before: usize = delete.iter().map(|r| r.end.min(start).saturating_sub(r.start.min(start))).sum();
                for r in delete.iter().rev() {
                    self.buffer.delete_chars(r.start, r.end);
                }
                self.store_register(text, false, true);
                let at = start - before;
                self.buffer.cursor = self.idx_to_cursor(at);
                if change {
                    self.enter_insert();
                    self.rendered_change = true;
                    self.kept_pair = Some(KeptPair { at, spans: left, empty: self.buffer.rope.clone() });
                } else {
                    self.finish_edit(l1, l1, left);
                    self.settle_on_seen();
                }
            }
            Operator::Lowercase | Operator::Uppercase | Operator::ToggleCase => {
                let revision = self.buffer.revision;
                if seen.is_empty() {
                    self.buffer.record_unchanged(lo, false);
                }
                // From the end, so a mapping that changes length (`ß` to
                // `SS`) leaves the ranges before it where they were.
                for r in seen.iter().rev() {
                    self.recase(r.start, r.end, op);
                }
                for (line, spans) in recased {
                    self.finish_edit(line, line, spans);
                }
                self.buffer.cursor = lo;
                self.settle_on_seen();
                let lo = self.buffer.cursor;
                self.land_for_undo(revision, lo);
                self.land_for_redo(revision);
            }
            Operator::Indent | Operator::Outdent => return false,
        }
        true
    }

    /// Project a window of lines for the existing motion and word-object resolvers.
    fn project_operator(&mut self, first: usize, last: usize) -> OperatorView {
        let cur = self.buffer.cursor;
        let mut lines = Vec::new();
        let mut text = String::new();
        for line in first..=last {
            let source = self.buffer.line_text(line);
            let len = source.chars().count();
            let marks = self.line_markers(line).unwrap_or_default();
            let cols = markers::visible(&marks, 0..len);
            let mut chars = source.chars().enumerate();
            for &col in &cols {
                let (_, c) = chars.find(|&(i, _)| i == col).unwrap();
                text.push(marks.glyphs.get(&col).copied().unwrap_or(c));
            }
            text.push('\n');
            lines.push(ProjectedLine { cols, len });
        }
        let mut buffer = Buffer::empty();
        buffer.rope = ropey::Rope::from_str(&text);
        buffer.cursor = Cursor::new(cur.line - first, lines[cur.line - first].cols.partition_point(|&c| c < cur.col));
        OperatorView { buffer, first, lines }
    }

    /// The outer option indicates whether the motion was resolved visually.
    /// The inner option preserves failures such as a find with no visible match.
    pub(super) fn rendered_operator_target(
        &mut self, op: Operator, m: Motion, count: usize,
    ) -> Option<Option<motion::MotionResult>> {
        use motion::MotionKind::{Exclusive, Inclusive};
        if !self.operators_see_rendered() {
            return None;
        }
        let from = self.buffer.cursor.line;
        let backward = matches!(m, Motion::WordBack { .. });
        let forward = matches!(m, Motion::WordForward { .. } | Motion::WordEnd { .. });
        if !backward && !forward && !matches!(m, Motion::Left | Motion::Right | Motion::FindChar { .. }) {
            return None;
        }
        let last_line = self.buffer.last_line();
        let mut radius = 0usize;
        loop {
            let first = if backward { from.saturating_sub(radius) } else { from };
            let last = if forward { from.saturating_add(radius).min(last_line) } else { from };
            let view = self.project_operator(first, last);
            let buffer = &view.buffer;
            let col = buffer.cursor.col;
            let res = match m {
                Motion::WordForward { big } if op == Operator::Change
                    && buffer.line_text(buffer.cursor.line).chars().nth(col).is_some_and(|c| !c.is_whitespace()) =>
                {
                    Some(motion::MotionResult { target: motion::change_word_end(buffer, count, big), kind: Inclusive })
                }
                Motion::Left | Motion::Right => {
                    let col = if m == Motion::Left {
                        col.saturating_sub(count)
                    } else {
                        col.saturating_add(count).min(buffer.line_len(buffer.cursor.line))
                    };
                    Some(motion::MotionResult { target: Cursor::new(buffer.cursor.line, col), kind: Exclusive })
                }
                _ => motion::resolve(buffer, m, count, 0, true, self.config.editor.tab_width),
            };
            // Grow only when clipping the projected document could have affected the result.
            // A single w step deliberately ends at this line's exclusive endpoint.
            let final_w_step = matches!(m, Motion::WordForward { .. }) && count == 1
                && res.as_ref().is_some_and(|r| r.kind == Exclusive) && col < buffer.line_len(buffer.cursor.line);
            if (backward && first > 0 && res.as_ref().is_none_or(|r| r.target.line == 0))
                || (forward && last < last_line && !final_w_step
                    && res.as_ref().is_none_or(|r| r.target.line == last - first))
            {
                radius = radius.saturating_mul(2).max(1);
                continue;
            }
            let Some(mut res) = res else { return Some(None) };
            let projected = res.target;
            res.target = view.source(projected);
            if res.kind == Exclusive && projected.col == 0 && res.target.line > from {
                res.target.col = 0;
            }
            return Some(Some(res));
        }
    }

    pub(super) fn rendered_word_object(&mut self, obj: char, around: bool, count: usize) -> Option<Option<(Cursor, Cursor)>> {
        if !matches!(obj, 'w' | 'W') || !self.operators_see_rendered() {
            return None;
        }
        let line = self.buffer.cursor.line;
        let mut view = self.project_operator(line, line);
        let mut selected: Option<Range<usize>> = None;
        let chars: Vec<_> = view.buffer.line_text(0).chars().collect();
        let len = chars.len();
        if view.buffer.cursor.col < len {
            for _ in 0..count {
                let Some(range) = object::word_at(&chars, view.buffer.cursor.col, around, obj == 'W') else { break };
                let start = selected.as_ref().map_or(range.start, |previous| previous.start);
                selected = Some(start..range.end);
                if range.end >= len {
                    break;
                }
                view.buffer.cursor.col = range.end;
            }
        }
        Some(selected.map(|range| {
            (view.source(Cursor::new(0, range.start)), view.source(Cursor::new(0, range.end - 1)))
        }))
    }

    /// `x` (`X` with `before`) on a rendered line: `count` seen characters
    /// from under the cursor (before it). True when it did the work.
    pub(super) fn delete_chars_rendered(&mut self, count: usize, before: bool) -> bool {
        if !self.operators_see_rendered() {
            return false;
        }
        let c = self.buffer.cursor;
        let Some(cols) = self.visible_cols(c.line) else { return false };
        let picked: Vec<usize> = if before {
            let left: Vec<usize> = cols.iter().copied().filter(|&v| v < c.col).collect();
            left[left.len().saturating_sub(count)..].to_vec()
        } else {
            cols.iter().copied().filter(|&v| v >= c.col).take(count).collect()
        };
        let (Some(&first), Some(&last)) = (picked.first(), picked.last()) else {
            // Nothing seen there: as on an empty line, an undo step that
            // changes nothing.
            self.buffer.record_unchanged(c, false);
            return true;
        };
        let base = self.buffer.rope.line_to_char(c.line);
        let (a, b) = if before { (base + first, base + c.col) } else { (base + c.col, base + last + 1) };
        self.operate_rendered(Operator::Delete, a, b)
    }

    /// A counted replacement can cross hidden closing and opening markers.
    /// Replace the graphemes, retaining the intervening source verbatim.
    pub(super) fn replace_rendered(&mut self, chars: &[char], ch: char, count: usize) -> bool {
        if count == 0 || !self.operators_see_rendered() {
            return false;
        }
        let cur = self.buffer.cursor;
        let Some(marks) = self.line_markers(cur.line) else { return false };
        if marks.spans.is_empty() {
            return false;
        }
        let cols = markers::visible(&marks, cur.col..chars.len());
        let tw = self.config.editor.tab_width.max(1);
        let mut replacements = vec![None; chars.len()];
        let mut next = 0;
        let mut last = cur.col;
        let mut atoms = marks.atoms.iter().peekable();
        for index in 0..count {
            let Some(&col) = cols.get(next) else { return true };
            while atoms.peek().is_some_and(|a| a.end <= col) {
                atoms.next();
            }
            let end = match atoms.peek() {
                Some(a) if a.contains(&col) => a.end,
                _ => writer::graphemes_from(chars, col, 1, tw).0,
            };
            let replacement = match ch {
                '\n' if index > 0 => String::new(),
                '\t' if self.config.editor.expand_tab => {
                    let width = if index == 0 {
                        let cells = motion::goal_start_cells(&self.buffer, cur, tw);
                        tw - cells % tw
                    } else { tw };
                    " ".repeat(width)
                }
                _ => ch.to_string(),
            };
            replacements[col] = Some((end, replacement));
            last = col;
            next += 1;
            while cols.get(next).is_some_and(|&c| c < end) {
                next += 1;
            }
        }
        let mut map = vec![0; chars.len() + 1];
        let mut draft = Vec::new();
        let mut skip = 0;
        for (i, &c) in chars.iter().enumerate() {
            if let Some((end, text)) = &replacements[i] {
                draft.extend(text.chars());
                skip = *end;
            } else if i >= skip {
                draft.push(c);
            }
            map[i + 1] = draft.len();
        }
        let end = replacements[last].as_ref().unwrap().0;
        let base = self.buffer.rope.line_to_char(cur.line);
        if self.buffer.delete_chars(base + cur.col, base + end).is_some() {
            let source: String = draft[cur.col..map[end]].iter().collect();
            self.buffer.insert_str(cur, &source);
            self.buffer.cursor = if ch == '\n' {
                Cursor::new(cur.line + 1, 0)
            } else {
                Cursor::new(cur.line, map[end] - 1)
            };
            let spans = marks.spans.iter().map(|s| s.mapped(|i| map[i])).collect();
            self.finish_edit(cur.line, cur.line + usize::from(ch == '\n'), spans);
            self.settle_on_seen();
        }
        true
    }

    fn scan_edit(&self, source: &str) -> Vec<Span> {
        let mut spans = Vec::new();
        let mut base = 0;
        let mut entering = TexCont::None;
        for line in source.split('\n') {
            let scanned = if self.buffer.syntax == Syntax::Tex {
                let found = crate::render::tex::math_spans(line, entering);
                entering = crate::render::tex::next_cont(line, entering);
                found
            } else {
                inline::scan_styled(line, &self.config.markdown)
            };
            spans.extend(scanned.into_iter().map(|s| Span::new(s.outer, s.inner).mapped(|i| base + i)));
            base += line.chars().count() + 1;
        }
        spans
    }

    /// Check the complete draft, including unchanged neighbours. Matching
    /// only delimiter counts misses closers that bind to a different opener.
    fn checked_edit(&self, source: &str, mut expected: Vec<Span>, cursor: usize) -> Option<(String, usize)> {
        expected.sort_by_key(|s| (s.outer.start, std::cmp::Reverse(s.outer.end)));
        let scanned = self.scan_edit(source);
        if expected.is_empty() || scanned == expected {
            return None;
        }
        let chars: Vec<_> = source.chars().collect();
        let markdown = self.buffer.syntax != Syntax::Tex;
        for parsed in [None, Some(scanned.as_slice())] {
            let (fixed, intended, at) = markers::rebuild(&chars, &expected, cursor, markdown, parsed);
            if self.scan_edit(&fixed) == intended {
                return Some((fixed, at));
            }
        }
        None
    }

    fn finish_edit(&mut self, line: usize, last: usize, expected: Vec<Span>) {
        let base = self.buffer.rope.line_to_char(line);
        let end = self.buffer.rope.line_to_char(last) + self.buffer.line_len(last);
        if expected.iter().any(|s| s.outer.end > end - base) {
            // A protected range prevented part of the edit.
            return;
        }
        let old = self.buffer.rope.slice(base..end).to_string();
        let cursor = self.buffer.char_index(self.buffer.cursor).saturating_sub(base);
        let Some((new, at)) = self.checked_edit(&old, expected, cursor) else { return };
        // Limit the history entry to the changed part.
        let prefix = old.chars().zip(new.chars()).take_while(|(a, b)| a == b).count();
        let suffix = old.chars().rev().zip(new.chars().rev()).take_while(|(a, b)| a == b).count()
            .min((end - base).min(new.chars().count()) - prefix);
        let insert: String = new.chars().skip(prefix).take(new.chars().count() - prefix - suffix).collect();
        let range = base + prefix..end - suffix;
        if self.buffer.is_editable(&range) {
            self.buffer.delete_chars(range.start, range.end);
            let start = self.idx_to_cursor(range.start);
            self.buffer.insert_exact(start, &insert);
            self.buffer.cursor = self.idx_to_cursor(base + at);
        }
    }

    /// Expand enclosing spans and shift later ones, leaving atoms outside.
    fn inserted(spans: &mut Vec<Span>, col: usize, n: usize, own: Vec<Span>) {
        for s in spans.iter_mut() {
            if s.outer.start >= col {
                *s = s.mapped(|i| i + n);
            } else if s.inner.start <= col && col <= s.inner.end {
                s.inner.end += n;
                s.outer.end += n;
            }
        }
        spans.extend(own.into_iter().map(|s| s.mapped(|i| i + col)));
    }

    pub(super) fn put_rendered(&mut self, cur: Cursor, after: bool, text: &str, count: usize) -> bool {
        if !self.operators_see_rendered() {
            return false;
        }
        let Some(marks) = self.line_markers(cur.line) else { return false };
        let chars: Vec<char> = self.buffer.line_text(cur.line).chars().collect();
        let atom = marks.atoms.iter().find(|r| r.contains(&cur.col));
        let col = if let Some(atom) = atom {
            let outer = marks.spans.iter().find(|s| s.inner == *atom).map_or(atom, |s| &s.outer);
            if after { outer.end } else { outer.start }
        } else {
            cur.col.saturating_add(usize::from(after)).min(chars.len())
        };
        let mut spans = marks.spans;
        let dest = if atom.is_some() { &[][..] } else { &spans };
        let own = self.scan_edit(text);
        let (col, text, own) = markers::put(&chars, dest, col, text, &own, count);
        let at = Cursor::new(cur.line, col);
        if self.buffer.insert_str(at, &text) {
            let n = text.chars().count();
            let lines = text.matches('\n').count();
            self.buffer.cursor = if lines > 0 { at } else { Cursor::new(cur.line, col + n.saturating_sub(1)) };
            Self::inserted(&mut spans, col, n, own);
            self.finish_edit(cur.line, cur.line + lines, spans);
            self.settle_on_seen();
        }
        true
    }

    /// A change can expose a delimiter even if it started outside a style.
    /// Finalize once the insert session has supplied its entire replacement.
    pub(super) fn drop_unused_markers(&mut self) {
        let Some(kept) = self.kept_pair.take() else { return };
        let suffix_len = kept.empty.len_chars() - kept.at;
        let Some(end) = self.buffer.rope.len_chars().checked_sub(suffix_len) else { return };
        if end < kept.at
            || self.buffer.rope.slice(..kept.at) != kept.empty.slice(..kept.at)
            || self.buffer.rope.slice(end..) != kept.empty.slice(kept.at..)
        {
            return;
        }
        let line = kept.empty.char_to_line(kept.at);
        let col = kept.at - kept.empty.line_to_char(line);
        let mut spans = kept.spans;
        Self::inserted(&mut spans, col, end - kept.at, Vec::new());
        self.finish_edit(line, self.buffer.rope.char_to_line(end), spans);
    }
}
