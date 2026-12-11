//! The Normal-mode cursor on a drawn block's rows (laid-out display math,
//! a Mermaid diagram, an expanded embed) while its line is rendered
//! (`layout.reveal = "insert"`, #217).

use super::*;

impl App {
    /// `j`, `k`, `gg`, `G` or a page motion over drawn rows
    /// ([`frame::drawn_motion`]), keeping the row reached as the pane's
    /// [`frame::ReadingTop`]. On a drawn row, `w`/`e` step to the next row
    /// or line and `b` to the one before, and `h`, `l`, `0`, `^`, `$`, `f`
    /// stay. False when the motion touches no drawn row, or the cursor's
    /// line shows its source: the motion is then made as on the text.
    pub(super) fn move_drawn_block(&mut self, motion: Motion, count: usize) -> bool {
        if self.view || !self.cursor_line_rendered() {
            return false;
        }
        let area = Rect::new(0, 0, self.term_size.0, self.term_size.1);
        // A drawn row is one position: a word motion goes on to the next
        // row or line, and a motion within the line has nowhere to go
        // that would not be through hidden source.
        let within = matches!(motion, Motion::WordForward { .. } | Motion::WordEnd { .. } | Motion::WordBack { .. }
            | Motion::Left | Motion::Right | Motion::LineStart | Motion::LineFirstNonBlank | Motion::LineEnd
            | Motion::FindChar { .. });
        let motion = match motion {
            _ if !within || frame::drawn_edit_line(self, area).is_none() => motion,
            Motion::WordForward { .. } | Motion::WordEnd { .. } => Motion::Down,
            Motion::WordBack { .. } => Motion::Up,
            _ => return true,
        };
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

    /// Keep `top` as the focused pane's drawn row, or none: where a scroll
    /// (`Ctrl-e`, `Ctrl-y`, the wheel) left a Normal-mode cursor. Read-only
    /// mode keeps its own view and is left alone.
    pub(super) fn keep_drawn_row(&mut self, top: Option<frame::ReadingTop>) {
        if self.view {
            return;
        }
        match top {
            Some(top) => {
                self.reading.insert(self.focus_pane, top);
            }
            None => self.forget_reading(),
        }
    }

    /// `H`, `M` or `L` when the screen row it names is a drawn block's
    /// ([`frame::drawn_screen_row`]). False otherwise: the motion is then
    /// resolved to a line as before.
    pub(super) fn move_drawn_screen(&mut self, motion: Motion) -> bool {
        if self.view || !matches!(motion, Motion::ScreenTop | Motion::ScreenMiddle | Motion::ScreenBottom)
            || !self.cursor_line_rendered()
        {
            return false;
        }
        let area = Rect::new(0, 0, self.term_size.0, self.term_size.1);
        let Some((cursor, top)) = frame::drawn_screen_row(self, area, motion) else {
            return false;
        };
        self.buffer.cursor = cursor;
        self.forget_reading();
        self.reading.insert(self.focus_pane, top);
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

/// What a Normal-mode command does on drawn blocks ([`App::drawn_block_command`]).
enum OnBlock {
    /// Run the operator over whole lines `.0..=.1`, from `.2`.
    Lines(Operator, usize, usize, Cursor),
    /// A characterwise edit of what is drawn: refused.
    Refuse,
    /// Paste from this cursor (after or before its line) when the register
    /// is linewise; refused when it is not.
    Paste(Cursor),
    /// A line motion with nowhere to go: nothing happens.
    Nothing,
    /// Not about a drawn block: the command runs as on the text.
    Pass,
}

/// The message for an edit a drawn block refuses.
const REFUSED: &str = "drawn block — press i to edit";

impl App {
    /// A Normal-mode edit with the cursor on, or a line motion reaching, a
    /// drawn block (laid-out math, a Mermaid diagram, an expanded embed, a
    /// table) while its line is rendered: what is seen is one unit.
    /// Linewise operators (`dd`, `yy`, `cc`, `D`, `C`, `S`, `>>`, a `d`/`y`/`c`
    /// over lines) take its source lines whole, delimiters included, and a
    /// linewise `p`/`P` goes after or before it. Characterwise edits are
    /// refused with a flash, the text untouched. True when the command was
    /// handled here; a paste only has its cursor moved and runs after.
    pub(super) fn drawn_block_command(&mut self, action: &Action, count: usize) -> bool {
        if self.view || self.mode != Mode::Normal || !edits_text(action) || !self.cursor_line_rendered() {
            return false;
        }
        self.refresh_blocks();
        let cursor = self.buffer.cursor;
        // What needs `&mut self` is found before the rows are borrowed.
        let object = match action {
            Action::Operator { target: Target::Object { key, around }, .. } => self.object_bounds(*key, *around),
            _ => None,
        };
        self.buffer.cursor = cursor;
        let target = match action {
            Action::Operator { target: Target::Motion(m), .. } if !matches!(m, Motion::Up | Motion::Down) => {
                let m = self.resolve_screen_motion(*m);
                motion::resolve(&self.buffer, m, count, self.viewport_height(), true, self.config.editor.tab_width)
            }
            _ => None,
        };
        let area = Rect::new(0, 0, self.term_size.0, self.term_size.1);
        let last = self.buffer.last_line();
        let plan = frame::with_drawn_units(self, area, |unit| {
            let of = |line: usize| unit(line).unwrap_or(line..line + 1);
            let here = unit(cursor.line);
            // `n` units past `from` downwards or upwards, and whether a block
            // was among them; `None` when there are not that many.
            let step = |from: Range<usize>, n: usize, down: bool, clamp: bool| {
                let mut range = from;
                let mut touched = here.is_some();
                for _ in 0..n {
                    let next = if down {
                        (range.end <= last).then(|| of(range.end))
                    } else {
                        range.start.checked_sub(1).map(of)
                    };
                    let Some(next) = next else {
                        if clamp { break }
                        return None;
                    };
                    touched |= unit(next.start).is_some();
                    range = range.start.min(next.start)..range.end.max(next.end);
                }
                Some((range, touched))
            };
            let lines = |op: Operator, (range, touched): (Range<usize>, bool)| {
                if !touched {
                    return OnBlock::Pass;
                }
                if matches!(op, Operator::Lowercase | Operator::Uppercase | Operator::ToggleCase) {
                    return OnBlock::Refuse;
                }
                // A yank leaves the cursor where it was when the range starts
                // with the cursor's own block or line, as `yy` and `yj` do.
                let start = if of(cursor.line).start == range.start { cursor } else { Cursor::new(range.start, 0) };
                OnBlock::Lines(op, range.start, range.end - 1, start)
            };
            match *action {
                Action::Operator { op, target: Target::Line } => lines(op, step(of(cursor.line), count - 1, true, true).unwrap()),
                Action::Operator { op, target: Target::Motion(m @ (Motion::Up | Motion::Down)) } => {
                    match step(of(cursor.line), count, m == Motion::Down, false) {
                        Some(found) => lines(op, found),
                        None if here.is_some() => OnBlock::Nothing,
                        None => OnBlock::Pass,
                    }
                }
                Action::Operator { op, target: Target::Motion(_) } => match target {
                    Some(res) if !of(cursor.line).contains(&res.target.line) => {
                        let linewise = res.kind == motion::MotionKind::Linewise;
                        if here.is_none() && !(linewise && unit(res.target.line).is_some()) {
                            return OnBlock::Pass;
                        }
                        let (lo, hi) = (cursor.line.min(res.target.line), cursor.line.max(res.target.line));
                        lines(op, (of(lo).start..of(hi).end, true))
                    }
                    _ if here.is_some() => OnBlock::Refuse,
                    _ => OnBlock::Pass,
                },
                Action::Operator { op, target: Target::Object { .. } } if here.is_some() => match object {
                    Some((first, last, linewise)) if linewise || first.line != last.line => {
                        lines(op, (of(first.line).start..of(last.line).end, true))
                    }
                    _ => OnBlock::Refuse,
                },
                _ if here.is_none() => OnBlock::Pass,
                Action::DeleteToEol => lines(Operator::Delete, step(of(cursor.line), count - 1, true, true).unwrap()),
                Action::ChangeToEol => lines(Operator::Change, step(of(cursor.line), count - 1, true, true).unwrap()),
                Action::YankLine => lines(Operator::Yank, step(of(cursor.line), count - 1, true, true).unwrap()),
                Action::PasteAfter | Action::PasteBefore => {
                    let block = of(cursor.line);
                    let line = if *action == Action::PasteAfter { block.end - 1 } else { block.start };
                    OnBlock::Paste(Cursor::new(line, 0))
                }
                Action::Operator { .. } => OnBlock::Pass,
                _ => OnBlock::Refuse,
            }
        });
        match plan.unwrap_or(OnBlock::Pass) {
            OnBlock::Pass => false,
            OnBlock::Nothing => true,
            OnBlock::Refuse => {
                self.notify(REFUSED, FlashKind::Info);
                true
            }
            OnBlock::Paste(at) => {
                // Read here, once on a block, as the clipboard may be the
                // register; the paste reads it again.
                let named = self.pending_register;
                let linewise = self.take_register().map(|r| r.linewise);
                self.pending_register = named;
                match linewise {
                    // The paste itself runs as on the text, from the block's edge.
                    Some(true) => {
                        self.buffer.cursor = at;
                        false
                    }
                    Some(false) => {
                        self.notify(REFUSED, FlashKind::Info);
                        true
                    }
                    None => false,
                }
            }
            OnBlock::Lines(op, first, last, start) => {
                if op != Operator::Yank {
                    self.forget_reading();
                }
                self.operate_linewise(op, first, last, start);
                true
            }
        }
    }
}

/// Whether `action` may change the text under the cursor in Normal mode: the
/// commands [`App::drawn_block_command`] looks at. Insert entries are not
/// among them: they show the block's source ([`App::prepare_drawn_edit`]).
fn edits_text(action: &Action) -> bool {
    matches!(
        action,
        Action::Operator { .. }
            | Action::DeleteChar
            | Action::DeleteCharBack
            | Action::DeleteToEol
            | Action::ChangeToEol
            | Action::YankLine
            | Action::ReplaceChar(_)
            | Action::JoinLines
            | Action::ToggleCase
            | Action::PasteAfter
            | Action::PasteBefore
            | Action::ToggleBold
            | Action::ToggleItalic
            | Action::ToggleHighlight
            | Action::ToggleCode
            | Action::ToggleTask
            | Action::InsertLink
            | Action::SetHeading(_)
            | Action::ClearHeading
            | Action::ListShift { .. }
            | Action::FixList
            | Action::ListItemMove { .. }
            | Action::MoveLines { .. }
    )
}
