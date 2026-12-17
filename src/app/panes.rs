use super::*;

impl App {
    // ---------------------------------------------------------------- panes

    /// The document the focused pane is showing. Every `self.buffer` in this
    /// file resolves through here (see the `Deref` impl).
    pub fn current(&self) -> usize {
        self.layout
            .pane(self.focus_pane)
            .map(|p| p.doc)
            .unwrap_or(0)
            .min(self.docs.len().saturating_sub(1))
    }

    pub(super) fn focused_pane(&self) -> Option<&Pane> {
        self.layout.pane(self.focus_pane)
    }

    /// Fit every pane's view to the layout just recomputed.
    pub(super) fn resize_panes(&self, terminal: bool) {
        self.reset_half_pages();
        for (id, rect) in self.layout.geometry(self.pane_area()).panes {
            if let Some(pane) = self.layout.pane(id) {
                frame::resize_view(self, pane, rect, terminal);
            }
        }
    }

    /// Drop the 'scroll' of each pane whose text height is no longer the
    /// one it was set at, so `Ctrl-d` moves half the height again, as
    /// Neovim's `win_new_height` does on every height change, and the
    /// 'scroll' of each closed pane. Run wherever the height can change:
    /// a layout pass, after each input event (zen, `:set hints`) and a
    /// config reload, so a change that comes back is still seen.
    pub(super) fn reset_half_pages(&self) {
        let mut half_page = self.half_page.borrow_mut();
        if half_page.is_empty() {
            return;
        }
        let panes = self.layout.geometry(self.pane_area()).panes;
        half_page.retain(|id, &mut (_, height)| {
            panes.iter().any(|&(pane, rect)| pane == *id && frame::pane_text_height(self, rect) == height)
        });
    }

    pub(super) fn restore_margin(&self, id: PaneId) {
        if let Some(pane) = self.layout.pane(id) {
            let mut top = pane.scroll.top.get();
            if let Some(eof) = &mut top.eof {
                eof.explicit = false;
                pane.scroll.top.set(top);
            }
        }
    }

    /// The focused pane's scroll position — a hint the renderer refines.
    #[cfg(test)]
    pub fn scroll_hint(&self) -> usize {
        self.focused_pane().map(|p| p.scroll.get()).unwrap_or(0)
    }

    /// Where read-only mode's view in `pane` was scrolled to, if it was.
    pub fn reading_top(&self, pane: PaneId) -> Option<frame::ReadingTop> {
        self.reading.get(&pane).copied()
    }

    /// Let go of where the focused pane's read-only view was scrolled to:
    /// a jump (a search, `5G`) puts its line on top, even when it lands on
    /// the cursor already parked for that view, at the start of a laid-out
    /// block the view is inside, say.
    pub(super) fn forget_reading(&mut self) {
        self.reading.remove(&self.focus_pane);
    }

    /// The whole area panes are laid out in — the frame minus the tree sidebar
    /// and the status line, matching what the renderer does.
    pub(super) fn pane_area(&self) -> Rect {
        crate::render::frame::pane_area(self, Rect {
            x: 0,
            y: 0,
            width: self.term_size.0,
            height: self.term_size.1,
        })
    }

    /// Split, for tests in other modules (the renderer's).
    #[cfg(test)]
    pub fn split_pane_for_test(&mut self, vertical: bool) {
        self.split_pane(vertical);
    }

    /// `<leader>sv` / `<C-w>v` / `:vsplit` — a second view onto the same
    /// document, side by side (or stacked, for a horizontal split).
    pub(super) fn split_pane(&mut self, vertical: bool) {
        let doc = self.current();
        let scroll = self.focused_pane().map(|p| p.scroll.clone()).unwrap_or_default();
        let cursor = self.buffer.cursor;
        let id = self.next_pane_id;
        self.next_pane_id += 1;
        if self.layout.split(self.focus_pane, vertical, Pane { id, doc, scroll, weight: crate::render::pane::EVEN, cursor }) {
            self.copy_folds(self.focus_pane, id);
            let anchor = self.scroll_anchors.borrow().get(&self.focus_pane).cloned();
            if let Some(anchor) = anchor {
                self.scroll_anchors.borrow_mut().insert(id, anchor);
            }
            if let Some(top) = self.reading_top(self.focus_pane) {
                self.reading.insert(id, top);
            }
            self.focus_pane = id;
            self.resize_panes(false);
            self.touch_status();
        }
    }

    /// Close the focused pane. The last one stays: with no pane there is
    /// nothing to draw, and the document is not what is being closed here.
    pub(super) fn close_pane(&mut self) -> bool {
        if self.layout.count() < 2 {
            return false;
        }
        let gone = self.focus_pane;
        // Pick the neighbour BEFORE the tree forgets where this pane was.
        let area = self.pane_area();
        let next = self
            .layout
            .neighbor(area, gone, Dir::Left)
            .or_else(|| self.layout.neighbor(area, gone, Dir::Up))
            .or_else(|| self.layout.neighbor(area, gone, Dir::Right))
            .or_else(|| self.layout.neighbor(area, gone, Dir::Down));
        self.layout.close(gone);
        self.drop_folds_of_closed_panes();
        self.focus_pane = next.unwrap_or_else(|| self.layout.ids()[0]);
        self.resize_panes(false);
        self.sync_after_input();
        self.touch_status();
        true
    }

    /// `<C-w>o` — close every pane but this one.
    pub(super) fn only_pane(&mut self) {
        let Some(pane) = self.focused_pane().cloned() else {
            return;
        };
        self.layout = Node::Leaf(pane);
        self.resize_panes(false);
        self.drop_folds_of_closed_panes();
        self.touch_status();
    }

    pub(super) fn focus_pane_id(&mut self, id: PaneId) {
        let Some(pane) = self.layout.pane(id) else { return };
        if id == self.focus_pane {
            return;
        }
        let cursor = pane.cursor;
        // Typing goes on in the pane focus moves to, as a session of its own:
        // the one here ends, as Esc would, with its own undo step.
        let inserting = self.mode == Mode::Insert;
        self.end_insert_session();
        self.focus_pane = id;
        // Restore where this pane was looking. `sync_after_input` clamps it,
        // which is what catches a saved position that edits elsewhere have run
        // off the end of.
        self.buffer.cursor = cursor;
        if inserting {
            self.begin_insert_session();
        }
        // A selection belongs to the pane it was made in: `sync_after_input`
        // ends it here.
        self.sync_after_input();
        self.touch_status();
    }

    /// `<C-w>w` — cycle through the panes in layout order.
    pub(super) fn cycle_pane(&mut self) {
        let ids = self.layout.ids();
        if ids.len() < 2 {
            return;
        }
        let i = ids.iter().position(|id| *id == self.focus_pane).unwrap_or(0);
        self.focus_pane_id(ids[(i + 1) % ids.len()]);
    }
}
