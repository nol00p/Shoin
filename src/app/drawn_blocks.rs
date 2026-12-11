//! The Normal-mode cursor on a drawn block's rows (laid-out display math,
//! a Mermaid diagram, an expanded embed) while its line is rendered
//! (`layout.reveal = "insert"`, #217).

use super::*;

impl App {
    /// `j`, `k`, `gg` or `G` over drawn rows ([`frame::drawn_motion`]),
    /// keeping the row reached as the pane's [`frame::ReadingTop`]. False
    /// when the motion touches no drawn row, or the cursor's line shows its
    /// source: the motion is then made as on the text.
    pub(super) fn move_drawn_block(&mut self, motion: Motion, count: usize) -> bool {
        if self.view || !self.cursor_line_rendered() {
            return false;
        }
        let area = Rect::new(0, 0, self.term_size.0, self.term_size.1);
        let Some((cursor, top)) = frame::drawn_motion(self, area, motion, count) else {
            return false;
        };
        self.buffer.cursor = cursor;
        self.forget_reading();
        if let Some(top) = top {
            self.reading.insert(self.focus_pane, top);
        } else {
            self.rest_after_move(motion);
        }
        true
    }

    /// Before `i`, `a`, `I`, `A`, `o` or `O` on a math or Mermaid row: the
    /// cursor goes to the start of the source line that drew the row, so
    /// Insert opens there and not on the line the row was parked by.
    pub(super) fn prepare_drawn_edit(&mut self) {
        // Tables have their own source rows, and all rows of an embed
        // already map to its host directive.
        let kind = self.blocks.kinds.get(self.buffer.cursor.line);
        if !matches!(kind, Some(BlockKind::MathBlock | BlockKind::FenceOpen(_) | BlockKind::FenceBody { .. } | BlockKind::FenceClose))
            || self.view || !self.cursor_line_rendered()
        {
            return;
        }
        let area = Rect::new(0, 0, self.term_size.0, self.term_size.1);
        if let Some(line) = frame::drawn_edit_line(self, area) {
            if line != self.buffer.cursor.line {
                self.buffer.cursor = Cursor::new(line, 0);
            }
        }
    }
}
