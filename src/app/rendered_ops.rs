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
    /// The opening markers' length before `at`, the closing ones' after.
    open: usize,
    close: usize,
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
        let l2 = self.buffer.rope.char_to_line(end - 1);
        let mut delete: Vec<Range<usize>> = Vec::new();
        let mut inserts = Vec::new();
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
            inserts.extend(cut.insert.into_iter().map(|(at, text)| (base + at, text)));
            // Case changes touch visible text, leaving replacement atoms alone.
            if matches!(op, Operator::Lowercase | Operator::Uppercase | Operator::ToggleCase) {
                for c in markers::visible(&marks, from..to) {
                    if marks.glyphs.contains_key(&c) { continue; }
                    let end = c + 1;
                    match seen.last_mut() {
                        Some(last) if last.end == c + base => last.end = end + base,
                        _ => seen.push(c + base..end + base),
                    }
                }
            }
            text.push_str(&cut.text);
            if line == l1 {
                kept = cut.kept;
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
                let mut ahead = 0;
                let mut ranges = delete.iter().peekable();
                let mut removed = 0;
                let mapped = inserts.into_iter().map(|(col, markers)| {
                    while ranges.peek().is_some_and(|r| r.end <= col) {
                        removed += ranges.next().unwrap().len();
                    }
                    let within = ranges.peek().map_or(0, |r| col.saturating_sub(r.start));
                    if col <= start {
                        ahead += markers.chars().count();
                    }
                    (col - removed - within, markers)
                }).collect::<Vec<_>>();
                for (col, markers) in mapped.into_iter().rev() {
                    let at = self.idx_to_cursor(col);
                    self.buffer.insert_str(at, &markers);
                }
                self.store_register(text, false, true);
                let at = start - before + ahead;
                self.buffer.cursor = self.idx_to_cursor(at);
                if change {
                    self.enter_insert();
                    self.rendered_change = true;
                    if !kept.is_empty() {
                        let open = kept.iter().map(|(o, _)| o.chars().count()).sum();
                        let close = kept.iter().map(|(_, c)| c.chars().count()).sum();
                        self.kept_pair = Some(KeptPair { at, open, close, empty: self.buffer.rope.clone() });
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
        let len = view.buffer.line_len(0);
        if view.buffer.cursor.col < len {
            for _ in 0..count {
                let lists = Lists::new(&view.buffer, &[], self.config.editor.tab_width);
                let Some(range) = object::resolve(&view.buffer, &lists, obj, around) else { break };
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

    /// Place a put at a visible boundary. Each copy is normalized before
    /// repeating, while the code fence accounts for the complete new body.
    pub(super) fn put_rendered(&mut self, cur: Cursor, after: bool, text: &str, count: usize) -> Option<(usize, String)> {
        if !self.operators_see_rendered() {
            return None;
        }
        let mut marks = self.line_markers(cur.line)?;
        let chars: Vec<char> = self.buffer.line_text(cur.line).chars().collect();
        let col = if let Some(atom) = marks.atoms.iter().find(|r| r.contains(&cur.col)) {
            let outer = if let Some(i) = marks.spans.iter().position(|s| s.inner == *atom) {
                // A put by an atom always stays outside its wrapper, even
                // when the register uses the same math delimiters.
                marks.spans.remove(i).outer
            } else {
                atom.clone()
            };
            if after { outer.end } else { outer.start }
        } else {
            cur.col.saturating_add(usize::from(after)).min(chars.len())
        };
        if text.contains('\n') {
            return Some((col, text.repeat(count)));
        }
        let own: Vec<Span> = inline::scan_styled(text, &self.config.markdown)
            .into_iter()
            .map(|s| Span::new(s.outer, s.inner))
            .collect();
        let (col, text) = markers::put(&chars, &marks.spans, col, text, &own, count);
        if let Some(code) = marks.spans.iter().find(|s| {
            s.inner.start <= col && col <= s.inner.end && chars[s.outer.start] == '`'
        }) {
            let before = &chars[code.inner.start..col];
            let after = &chars[col..code.inner.end];
            let body: String = before.iter().copied().chain(text.chars()).chain(after.iter().copied()).collect();
            let opening_len = code.inner.start - code.outer.start;
            let width = chars[code.outer.start..code.inner.start].iter().take_while(|&&c| c == '`').count();
            let longest = body.split(|c| c != '`').map(str::len).max().unwrap_or(0);
            let pad = body.starts_with('`') || body.ends_with('`');
            if longest >= width || pad != (opening_len > width) {
                let fence = "`".repeat(width.max(longest + 1));
                let gap = if pad { " " } else { "" };
                let base = self.buffer.rope.line_to_char(cur.line);
                self.buffer.delete_chars(base + code.inner.end, base + code.outer.end);
                self.buffer.insert_str(Cursor::new(cur.line, code.inner.end), &format!("{gap}{fence}"));
                self.buffer.delete_chars(base + code.outer.start, base + code.inner.start);
                self.buffer.insert_str(Cursor::new(cur.line, code.outer.start), &format!("{fence}{gap}"));
                return Some((col - opening_len + fence.len() + gap.len(), text));
            }
        }
        Some((col, text))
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
        let a = kept.at - kept.open;
        let old_end = kept.at + kept.close;
        let suffix_len = kept.empty.len_chars() - kept.at;
        let Some(body_end) = self.buffer.rope.len_chars().checked_sub(suffix_len) else { return };
        // The text between the retained delimiters is the replacement.
        // Confirm both anchors before rewriting either side.
        if body_end < kept.at
            || self.buffer.rope.slice(..kept.at) != kept.empty.slice(..kept.at)
            || self.buffer.rope.slice(body_end..) != kept.empty.slice(kept.at..)
        {
            return;
        }
        if body_end == kept.at {
            if self.buffer.delete_chars(a, old_end).is_some() {
                self.buffer.cursor = self.idx_to_cursor(a);
            }
            return;
        }
        if !matches!(kept.empty.char(a), '*' | '_' | '~' | '=' | '$') {
            return;
        }
        let body = self.buffer.rope.slice(kept.at..body_end).to_string();
        let trimmed = body.trim();
        if trimmed.len() == body.len() {
            return;
        }
        let leading = body.len() - body.trim_start().len();
        let replacement = if trimmed.is_empty() {
            body
        } else {
            let open = kept.empty.slice(a..kept.at);
            let close = kept.empty.slice(kept.at..old_end);
            let trailing = &body[leading + trimmed.len()..];
            format!("{}{open}{trimmed}{close}{trailing}", &body[..leading])
        };
        let end = body_end + kept.close;
        let cursor = self.buffer.char_index(self.buffer.cursor);
        if self.buffer.delete_chars(a, end).is_some() {
            let at = self.idx_to_cursor(a);
            self.buffer.insert_str(at, &replacement);
            let len = replacement.chars().count();
            self.buffer.cursor = self.idx_to_cursor(if cursor >= end {
                cursor - (end - a) + len
            } else {
                cursor.min(a + len)
            });
        }
    }
}
