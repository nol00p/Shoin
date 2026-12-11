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
#[derive(Clone, Copy, Debug)]
pub(super) struct KeptPair {
    /// Char index where typing goes: the opening markers end here.
    at: usize,
    /// The opening markers' length before `at`, the closing ones' after.
    open: usize,
    close: usize,
    /// The revision the change left: anything typed moves it.
    revision: u64,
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
        let spans: Vec<Span> = inline.iter().map(|s| Span::new(s.outer.clone(), s.inner.clone())).collect();
        let in_span = |r: &Range<usize>| spans.iter().any(|s| s.outer.start <= r.start && r.end <= s.outer.end);
        let mut marks = Marks::default();
        // The opening structure runs on over the blanks after it, which a
        // list marker may leave drawn (`- ` as `• `): they are its.
        if let Some(body) = map.body_start(&source) {
            marks.keep.push(0..body);
        }
        for op in &map.ops {
            let r = op.range().clone();
            match op {
                // Inline text drawn as something else: one thing.
                Conceal::Replace { .. } if in_span(&r) => marks.atoms.push(r),
                _ if in_span(&r) => {}
                // What the map hides or replaces outside every span is
                // structure too.
                _ => marks.keep.push(r),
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
        let l2 = self.buffer.rope.char_to_line(end - 1);
        let mut delete: Vec<Range<usize>> = Vec::new();
        let mut seen: Vec<Range<usize>> = Vec::new();
        let mut text = String::new();
        let mut kept = Vec::new();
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
            let cut = markers::cut(&chars, &marks, from..to, change && line == l1);
            delete.extend(cut.delete.iter().map(|r| r.start + base..r.end + base));
            // What a case operator changes: the text seen, an atom whole.
            for c in markers::visible(&marks, from..to) {
                let end = marks.atoms.iter().find(|r| r.start == c).map_or(c + 1, |r| r.end);
                match seen.last_mut() {
                    Some(last) if last.end == c + base => last.end = end + base,
                    _ => seen.push(c + base..end + base),
                }
            }
            text.push_str(&cut.text);
            if line == l1 {
                kept = cut.kept;
            }
            // The line break, when the range runs past it.
            if base + len < end && line < l2 {
                delete.push(base + len..base + len + 1);
                text.push('\n');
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
                    if !kept.is_empty() {
                        let open = kept.iter().map(|(o, _)| o.chars().count()).sum();
                        let close = kept.iter().map(|(_, c)| c.chars().count()).sum();
                        self.kept_pair = Some(KeptPair { at, open, close, revision: self.buffer.revision });
                    }
                } else {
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

    /// Where `m` takes an operator from the cursor on a rendered line, made
    /// over the text as seen, as the cursor makes it there
    /// ([`App::rendered_move`]): `dl` takes the next character seen, `dw`
    /// on a bold word goes on past its hidden closing `**` to the next
    /// word. `None` for any other motion, on a line showing its source, or
    /// when the motion leaves the line, which is then resolved as on raw
    /// text.
    pub(super) fn rendered_operator_target(&mut self, m: Motion, count: usize) -> Option<motion::MotionResult> {
        use motion::MotionKind::{Exclusive, Inclusive};
        if !self.operators_see_rendered() {
            return None;
        }
        let from = self.buffer.cursor;
        match m {
            Motion::Left | Motion::Right => {
                let cols = self.visible_cols(from.line)?;
                let col = if m == Motion::Right {
                    // Past the last character seen: the line's end.
                    let i = cols.partition_point(|&c| c < from.col);
                    let on = cols.get(i) == Some(&from.col);
                    cols.get(i + usize::from(on) + count - 1).copied().unwrap_or(self.buffer.line_len(from.line))
                } else {
                    // None seen before: nowhere to go, an empty range.
                    let i = cols.partition_point(|&c| c < from.col);
                    i.checked_sub(count.min(i)).filter(|&j| j < i).map_or(from.col, |j| cols[j])
                };
                Some(motion::MotionResult { target: Cursor::new(from.line, col), kind: Exclusive })
            }
            Motion::WordForward { .. } | Motion::WordBack { .. } | Motion::WordEnd { .. } => {
                if !self.rendered_move(m, count) {
                    return None;
                }
                let target = self.buffer.cursor;
                self.buffer.cursor = from;
                if target.line != from.line {
                    return None;
                }
                let kind = if matches!(m, Motion::WordEnd { .. }) { Inclusive } else { Exclusive };
                Some(motion::MotionResult { target: Cursor::new(target.line, target.col), kind })
            }
            _ => None,
        }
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

    /// `p`/`P` of one line of text onto a rendered line: where it goes and
    /// what it puts, for [`markers::put`]. `None` when the line shows its
    /// source or the text holds a line break.
    pub(super) fn put_rendered(&mut self, line: usize, col: usize, text: &str) -> Option<(usize, String)> {
        if !self.operators_see_rendered() || text.contains('\n') {
            return None;
        }
        let marks = self.line_markers(line)?;
        let chars: Vec<char> = self.buffer.line_text(line).chars().collect();
        let own: Vec<Span> = inline::scan_styled(text, &self.config.markdown)
            .into_iter()
            .map(|s| Span::new(s.outer, s.inner))
            .collect();
        Some(markers::put(&chars, &marks.spans, col, text, &own))
    }

    /// After a put on a rendered line: the cursor on a seen column.
    pub(super) fn settle_put(&mut self) {
        if self.operators_see_rendered() {
            self.settle_on_seen();
        }
    }

    /// Esc after a change that kept markers (`cw` on a bold word): with
    /// nothing typed, they go, so no empty pair is left.
    pub(super) fn drop_unused_markers(&mut self) {
        let Some(kept) = self.kept_pair.take() else { return };
        if kept.revision != self.buffer.revision {
            return;
        }
        let (a, b) = (kept.at - kept.open, kept.at + kept.close);
        if b <= self.buffer.rope.len_chars() && self.buffer.delete_chars(a, b).is_some() {
            self.buffer.cursor = self.idx_to_cursor(a);
        }
    }
}
