//! Lines that take no screen rows.
//!
//! Every line used to take at least one row. A closed fold breaks that: its
//! first line stands for the rest, which are still in the text but drawn
//! nowhere. The row index (`RenderCache::index`) reads a `Hidden` set and gives
//! each line in it zero rows, so drawing, scrolling, `locate` and mouse
//! hit-testing all skip it without knowing why it is hidden.
//!
//! The set is built by `of` from every source of hidden lines: closed folds,
//! display math, and Mermaid previews. A laid-out block draws its layout as
//! rows of its opening line, the way an embed draws its target, and the lines
//! after it take zero rows. `math_blocks` and `mermaid_blocks` identify closed
//! blocks from the Markdown classification.

use std::ops::Range;

use crate::render::markdown::block::{BlockCache, BlockKind};
use crate::text::fold::Folds;

/// Line ranges that take zero rows: sorted, disjoint, never touching.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Hidden {
    ranges: Vec<Range<usize>>,
}

impl Hidden {
    /// The union of `ranges`, in any order, overlapping or not. Empty ranges
    /// are dropped.
    pub fn from_ranges(ranges: impl IntoIterator<Item = Range<usize>>) -> Hidden {
        let mut all: Vec<Range<usize>> = ranges.into_iter().filter(|r| r.start < r.end).collect();
        all.sort_by_key(|r| r.start);
        let mut out: Vec<Range<usize>> = Vec::with_capacity(all.len());
        for r in all {
            match out.last_mut() {
                // Touching runs merge too: a run is then always followed by a
                // line that is shown, which is what `run_after` relies on.
                Some(last) if r.start <= last.end => last.end = last.end.max(r.end),
                _ => out.push(r),
            }
        }
        Hidden { ranges: out }
    }

    /// The runs, top to bottom.
    pub fn ranges(&self) -> &[Range<usize>] {
        &self.ranges
    }

    /// The run holding `line`, if it is hidden.
    pub fn run(&self, line: usize) -> Option<Range<usize>> {
        let i = self.ranges.partition_point(|r| r.end <= line);
        self.ranges.get(i).filter(|r| r.start <= line).cloned()
    }

    /// The line shown in place of `line`: itself when it is shown, else the
    /// line above its run (the fold's first line). A run starting at line 0
    /// has nothing above it, and answers with the line below it instead.
    pub fn shown(&self, line: usize) -> usize {
        match self.run(line) {
            Some(r) if r.start > 0 => r.start - 1,
            Some(r) => r.end,
            None => line,
        }
    }

    /// How many lines of `lines` are hidden.
    pub fn count_in(&self, lines: Range<usize>) -> usize {
        let from = self.ranges.partition_point(|r| r.end <= lines.start);
        self.ranges[from..]
            .iter()
            .take_while(|r| r.start < lines.end)
            .map(|r| r.end.min(lines.end) - r.start.max(lines.start))
            .sum()
    }

    /// `a..=b` grown to whole runs: from the line shown for `a` to the last
    /// line the one shown for `b` stands for.
    pub fn widen(&self, a: usize, b: usize) -> (usize, usize) {
        (self.shown(a), self.last_of(self.shown(b)))
    }

    /// The last line `line` stands for on screen: the end of the run right
    /// after it, or `line` itself when the next line is shown.
    pub fn last_of(&self, line: usize) -> usize {
        match self.run(line + 1) {
            Some(r) => r.end - 1,
            None => line,
        }
    }
}

/// Every line that takes no rows this frame: the lines closed folds hide, and
/// the lines after the opening line of each display block in `laid_out` (whole
/// blocks including their delimiters). Fold motions pass no blocks: `j`, `dd`
/// and `zc` see folds only.
pub fn of(folds: &Folds, laid_out: &[Range<usize>]) -> Hidden {
    Hidden::from_ranges(folds.ranges().chain(laid_out.iter().map(|b| b.start + 1..b.end)))
}

/// Every closed display math block in the document, top to bottom, as whole
/// line ranges: the opening `$$` line through the line that closes it. A
/// one-line `$$…$$` is a block of one line. A block left open (bounded by a
/// blank line or the end of the file) is not one: it keeps its per-line form.
///
/// Read off the block kinds and the carry state the classifier already
/// cached, and reads no text. Found once per classification and kept with it
/// (`BlockCache::closed_math`), so after the first lookup it costs nothing
/// until the kinds change.
pub fn math_blocks(blocks: &BlockCache) -> &[Range<usize>] {
    blocks.closed_math.get_or_init(|| scan(blocks))
}

/// Closed fences whose first info-string token is `mermaid`, in source order.
/// Each range includes both delimiters. The classifier decides which lines
/// open and close a fence, including inside list items.
pub fn mermaid_blocks(blocks: &BlockCache) -> &[Range<usize>] {
    blocks.closed_mermaid.get_or_init(|| {
        let mut found = Vec::new();
        let mut start = None;
        for (line, kind) in blocks.kinds.iter().enumerate() {
            match kind {
                BlockKind::FenceOpen(info) => {
                    start = (info.split_whitespace().next() == Some("mermaid")).then_some(line);
                }
                BlockKind::FenceClose => {
                    if let Some(start) = start.take() {
                        found.push(start..line + 1);
                    }
                }
                BlockKind::FenceBody { .. } => {}
                _ => start = None,
            }
        }
        found
    })
}

/// The closed Mermaid fence holding `line`.
pub fn mermaid_block_at(blocks: &BlockCache, line: usize) -> Option<Range<usize>> {
    match blocks.kinds.get(line)? {
        BlockKind::FenceOpen(_) | BlockKind::FenceBody { .. } | BlockKind::FenceClose => {
            block_at(mermaid_blocks(blocks), line)
        }
        _ => None,
    }
}

/// The closed display math block holding `line`, if there is one: a binary
/// search of `math_blocks`.
///
/// Every line of a block is a math line, so any other line is turned away by
/// its kind before the blocks are looked for: typing prose, which drops them
/// at each edit, never finds them again.
pub fn math_block_at(blocks: &BlockCache, line: usize) -> Option<Range<usize>> {
    if blocks.kinds.get(line) != Some(&BlockKind::MathBlock) {
        return None;
    }
    block_at(math_blocks(blocks), line)
}

fn block_at(found: &[Range<usize>], line: usize) -> Option<Range<usize>> {
    let i = found.partition_point(|b| b.end <= line);
    found.get(i).filter(|b| b.start <= line).cloned()
}

/// Walk the kinds once for `math_blocks`.
fn scan(blocks: &BlockCache) -> Vec<Range<usize>> {
    let n = blocks.kinds.len().min(blocks.carry.len());
    let mut out = Vec::new();
    let mut line = 0;
    while line < n {
        if opens_math(blocks, line) {
            match block_from(blocks, line, n) {
                Ok(b) => {
                    line = b.end;
                    out.push(b);
                }
                Err(past) => line = past,
            }
        } else {
            line += 1;
        }
    }
    out
}

/// Whether `line` opens a display block: a math line no block is open into.
fn opens_math(blocks: &BlockCache, line: usize) -> bool {
    blocks.kinds[line] == BlockKind::MathBlock && !in_open_math(blocks, line)
}

/// Whether a display block is open entering `line`.
fn in_open_math(blocks: &BlockCache, line: usize) -> bool {
    blocks.carry[line].open.in_math()
}

/// Whether a display block is still open leaving `line`. The carry entering
/// the next line says; after the last line, the state the classifier kept.
fn leaves_open(blocks: &BlockCache, line: usize, n: usize) -> bool {
    if line + 1 < n {
        in_open_math(blocks, line + 1)
    } else {
        blocks.math_open_at_end
    }
}

/// The block opened at `start`: `Ok` with its lines when a line closes it,
/// `Err` with the first line past it when nothing does.
fn block_from(blocks: &BlockCache, start: usize, n: usize) -> Result<Range<usize>, usize> {
    let mut line = start;
    loop {
        if !leaves_open(blocks, line, n) {
            return Ok(start..line + 1);
        }
        line += 1;
        // Still open where the next line is not math (the blank line that
        // bounds it) or at the end of the file: unclosed.
        if line >= n || blocks.kinds[line] != BlockKind::MathBlock {
            return Err(line);
        }
    }
}

/// A normalized display formula and the source line for each run of bytes.
/// TeX preprocessing can remove comments and metadata spanning several lines.
#[derive(Default)]
pub(super) struct MathSource {
    pub(super) text: String,
    lines: Vec<(usize, usize)>,
}

impl MathSource {
    pub(super) fn push(&mut self, text: &str, line: usize) {
        if text.is_empty() {
            return;
        }
        if self.lines.last().is_none_or(|&(_, previous)| previous != line) {
            self.lines.push((self.text.len(), line));
        }
        self.text.push_str(text);
    }

    pub(super) fn line_at(&self, offset: usize) -> usize {
        let after = self.lines.partition_point(|&(start, _)| start <= offset);
        self.lines.get(after.saturating_sub(1)).map_or(0, |&(_, line)| line)
    }

    pub(super) fn copy(&mut self, source: &Self, span: Range<usize>) {
        let mut start = span.start;
        let after = source.lines.partition_point(|&(offset, _)| offset <= start);
        let mut line = source.line_at(start);
        for &(offset, next_line) in source.lines[after..].iter().take_while(|&&(offset, _)| offset < span.end) {
            self.push(&source.text[start..offset], line);
            start = offset;
            line = next_line;
        }
        self.push(&source.text[start..span.end], line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::buffer::Buffer;

    fn blocks(text: &str) -> (Vec<Range<usize>>, BlockCache) {
        let mut b = Buffer::empty();
        b.insert_exact(crate::text::cursor::Cursor::new(0, 0), text);
        let c = BlockCache::build(&b, true, 4);
        (math_blocks(&c).to_vec(), c)
    }

    #[test]
    fn mermaid_discovery_uses_classified_fence_boundaries() {
        let mut b = Buffer::empty();
        b.insert_str(
            crate::text::cursor::Cursor::new(0, 0),
            concat!(
                "````mermaid title\n```\n~~~~\n`````\n",
                "10. item\n    ~~~ mermaid\n    graph TD\n    ~~~~\n",
                "````text\n```mermaid\n```\n````\n",
                "```Mermaid\n```\n",
                "```mermaid-extra\n```\n",
                "> ```mermaid\n> ```\n",
                "```mermaid\n``` trailing text",
            ),
        );
        let c = BlockCache::build(&b, true, 4);
        assert_eq!(mermaid_blocks(&c), &[0..4, 5..8]);
        assert_eq!(mermaid_block_at(&c, 0), Some(0..4));
        assert_eq!(mermaid_block_at(&c, 6), Some(5..8));
        assert_eq!(mermaid_block_at(&c, 7), Some(5..8));
        assert_eq!(mermaid_block_at(&c, 9), None);
        assert_eq!(mermaid_block_at(&c, 19), None);
    }

    /// A fence whose only closer is indented four columns is not closed, so
    /// it is never a diagram; three columns still close it.
    #[test]
    fn an_over_indented_closer_leaves_the_mermaid_fence_open() {
        let mut b = Buffer::empty();
        b.insert_str(crate::text::cursor::Cursor::new(0, 0), "~~~mermaid\ngraph TD\nA-->B\n    ~~~");
        assert!(mermaid_blocks(&BlockCache::build(&b, true, 4)).is_empty());
        let mut b = Buffer::empty();
        b.insert_str(crate::text::cursor::Cursor::new(0, 0), "~~~mermaid\ngraph TD\n   ~~~");
        assert_eq!(mermaid_blocks(&BlockCache::build(&b, true, 4)).to_vec(), vec![0..3]);
        let mut b = Buffer::empty();
        b.insert_str(
            crate::text::cursor::Cursor::new(0, 0),
            "- item\n  ```mermaid\n  graph TD\n      ```\n",
        );
        assert!(mermaid_blocks(&BlockCache::build(&b, true, 4)).is_empty(), "four past the item's text");
    }

    #[test]
    fn mermaid_discovery_tracks_incremental_edits() {
        use crate::text::cursor::Cursor;
        let mut b = Buffer::empty();
        b.insert_str(Cursor::new(0, 0), "```text\nflowchart TD\n``");
        let mut c = BlockCache::build(&b, true, 4);
        b.clear_dirty();
        assert!(mermaid_blocks(&c).is_empty());

        b.insert_str(Cursor::new(0, 0), "intro\n");
        b.insert_str(Cursor::new(1, 3), "mermaid ");
        b.insert_str(Cursor::new(3, 2), "`");
        let (first, last) = b.take_dirty().unwrap();
        c.invalidate_from(&b, first, last);
        assert_eq!(mermaid_blocks(&c).len(), 1);
        assert_eq!(mermaid_block_at(&c, 3), Some(1..4));

        b.insert_str(Cursor::new(3, 3), " text");
        let (first, last) = b.take_dirty().unwrap();
        c.invalidate_from(&b, first, last);
        assert!(mermaid_blocks(&c).is_empty());
    }

    /// Closed blocks, one-line blocks and blocks that run into each other are
    /// found; an unclosed one (bounded by a blank line, or the end of the
    /// file) is not.
    #[test]
    fn closed_math_blocks_are_found_and_unclosed_ones_are_not() {
        let (found, c) = blocks("p\n$$\nx\n$$\n$$y$$\n$$ a\nb $$\n\n$$\nopen\n\n- i\n  $$\n  z\n  $$\n$$\nlast");
        assert_eq!(found, vec![1..4, 4..5, 5..7, 12..15]);
        assert_eq!(math_block_at(&c, 2), Some(1..4));
        assert_eq!(math_block_at(&c, 3), Some(1..4));
        assert_eq!(math_block_at(&c, 4), Some(4..5));
        assert_eq!(math_block_at(&c, 6), Some(5..7));
        assert_eq!(math_block_at(&c, 9), None, "unclosed");
        assert_eq!(math_block_at(&c, 0), None);
        assert_eq!(math_block_at(&c, 16), None, "open at the end of the file");
        // A block closed on the file's last line, with no newline after it.
        let (found, ..) = blocks("$$\nx\n$$");
        assert_eq!(found, vec![0..3]);
        let (found, ..) = blocks("$$\nx");
        assert!(found.is_empty());
    }

    /// The state after the last line, kept by the classifier, follows edits
    /// there: closing a block on the last line (no newline after it) makes it
    /// a block, and opening the closer again unmakes it, with no full build.
    #[test]
    #[allow(clippy::single_range_in_vec_init)] // block ranges, not a range to expand
    fn a_block_closed_on_the_last_line_follows_edits_to_it() {
        use crate::text::cursor::Cursor;
        let mut b = Buffer::empty();
        b.insert_exact(Cursor::new(0, 0), "p\n$$\nx");
        let mut c = BlockCache::build(&b, true, 4);
        assert!(c.math_open_at_end);
        assert!(math_blocks(&c).is_empty());
        b.insert_str(Cursor::new(2, 1), "$$");
        let (line, last) = b.take_dirty().unwrap();
        c.invalidate_from(&b, line, last);
        assert!(!c.math_open_at_end);
        assert_eq!(math_blocks(&c), &[1..3]);
        assert_eq!(math_block_at(&c, 2), Some(1..3));
        // `x\$$`: an escaped dollar and a lone one, which close nothing.
        b.insert_str(Cursor::new(2, 1), "\\");
        let (line, last) = b.take_dirty().unwrap();
        c.invalidate_from(&b, line, last);
        assert!(c.math_open_at_end, "open again");
        assert!(math_blocks(&c).is_empty());
    }

    #[test]
    fn laid_out_blocks_hide_all_but_their_opening_line() {
        let h = of(&Folds::default(), &[2..5, 7..8]);
        assert_eq!(h.run(3), Some(3..5));
        assert_eq!(h.ranges().len(), 1);
        assert_eq!(h.shown(4), 2);
        assert_eq!(h.last_of(2), 4);
    }

    #[test]
    fn ranges_merge_and_answer_by_line() {
        let h = Hidden::from_ranges([5..8, 2..4, 3..5, 10..10, 12..13]);
        assert_eq!(h.ranges(), &[2..8, 12..13]);
        assert!(h.run(1).is_none());
        assert!(h.run(2).is_some() && h.run(7).is_some());
        assert!(h.run(8).is_none() && h.run(11).is_none());
        assert_eq!(h.run(12), Some(12..13));
        assert_eq!(h.shown(4), 1);
        assert_eq!(h.shown(9), 9);
        assert_eq!(h.last_of(1), 7);
        assert_eq!(h.last_of(8), 8);
        assert_eq!(Hidden::from_ranges(std::iter::once(0..2)).shown(1), 2);
        assert_eq!(h.widen(1, 1), (1, 7));
        assert_eq!(h.count_in(0..20), 7);
        assert_eq!(h.count_in(5..13), 4);
        assert_eq!(h.count_in(8..12), 0);
        assert_eq!(h.widen(5, 9), (1, 9));
        assert_eq!(h.widen(9, 11), (9, 12));
    }
}
