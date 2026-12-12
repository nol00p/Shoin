use super::*;

impl App {
    /// `>al` `<al` `>il` `<il` `>aL` `<aL`: shift lines `l1..=l2` of the item
    /// (or level) under the cursor, unless that would break the list's
    /// structure — then refuse, change nothing, and say why. The cursor stays
    /// on the same character of text.
    ///
    /// In a list inside a blockquote it works on the quote's lines with
    /// their markers off (`in_quote`).
    pub(super) fn shift_list(&mut self, outdent: bool, level: bool, l1: usize, l2: usize) {
        match self.list_quote(self.buffer.cursor.line) {
            Some((q, cache)) if q.contains(l1) && q.contains(l2) => {
                let (v1, v2) = (q.view_line(l1), q.view_line(l2));
                self.in_quote((q, cache), |app| app.shift_list_in(outdent, level, v1, v2))
            }
            _ => self.shift_list_in(outdent, level, l1, l2),
        }
    }

    fn shift_list_in(&mut self, outdent: bool, level: bool, l1: usize, l2: usize) {
        let width = self.config.editor.tab_width.max(1);
        let line = self.buffer.cursor.line;
        let lists = Lists::new(&self.buffer, &self.blocks.kinds, width);
        let top_level = lists.parent(line).is_none();
        let at_col = lists.item_indent(line).unwrap_or(0);
        // How far to shift, in the document's own steps rather than always
        // `tab_width`. Out, the item lands on its parent's column: it becomes
        // the parent's sibling, and a deeper item cannot skip a level. In, it
        // lines up with the children it joins, or else nests by the step the
        // nearest nesting in the file uses.
        //
        // A whole level moves by one step either way, and out no further than
        // its parent's column. Its own distance from that parent is what
        // changes, so it is not a measure of the step.
        let skip = if level { lists.level_items(line) } else { Vec::new() };
        let step = lists.step(line, &skip).unwrap_or(width);
        let gap = lists.parent(line).map(|p| at_col.saturating_sub(lists.item_indent(p).unwrap_or(0)));
        let cols = if outdent && level {
            gap.map_or(step, |g| step.min(g))
        } else if outdent {
            gap.unwrap_or(width)
        } else if level {
            step
        } else {
            lists
                .prev_sibling_bounds(line)
                .and_then(|(p, _)| lists.first_child(p))
                .and_then(|c| lists.item_indent(c))
                .filter(|&c| c > at_col)
                .map_or(step, |c| c - at_col)
        };
        let refusal = if outdent {
            top_level.then_some("already at the top level")
        } else if level {
            // A top-level list indented 4 columns is an indented code block
            // to every other Markdown tool. Shoin would still call it a list,
            // which only hides the problem. A tab is `width` columns too.
            let to = list::indent_cols(&self.buffer.line_text(l1), width) + cols;
            (top_level && to >= 4).then_some("a top-level list 4 columns in reads as code")
        } else {
            // The first child has nothing to nest under: it would only look
            // deeper while staying the same child of the same parent.
            lists.prev_sibling_bounds(line).is_none().then_some("nothing to indent under")
        };
        if let Some(why) = refusal {
            return self.notify(why, FlashKind::Error);
        }
        // A shift changes columns, never line numbers, so these still name
        // the same text afterwards: the item, the neighbours it may have left
        // behind, its first child (which `>il` and `<il` re-parent), and the
        // list it is about to join. A whole level keeps every relationship,
        // so there is nothing to redo.
        let mut touched = Vec::new();
        if !level {
            let prev = lists.prev_sibling_bounds(line).map(|b| b.0);
            touched.push(line);
            touched.extend(lists.first_child(line));
            touched.extend(prev);
            touched.extend(lists.next_sibling_bounds(line).map(|b| b.0));
            if outdent {
                touched.extend(lists.parent(line));
            } else {
                touched.extend(prev.and_then(|p| lists.first_child(p)));
            }
        }
        let starts = list_starts(&lists, &touched);

        let at = self.buffer.cursor;
        let before = self.buffer.line_len(at.line) as isize;
        self.shift_lines_by(l1, l2, outdent, cols, true);
        if self.config.editor.list_renumber && !touched.is_empty() {
            self.renumber_lists(&touched, &starts, l1);
        }
        let moved = self.buffer.line_len(at.line) as isize - before;
        self.buffer.cursor = Cursor::new(at.line, (at.col as isize + moved).max(0) as usize);
    }

    /// `Alt-j` / `Alt-k`: move the item under the cursor, children and all,
    /// past `count` of its siblings — stopping at the end of the list rather
    /// than failing when the count is larger. It never leaves its list: that
    /// is what `<al` is for.
    ///
    /// In Visual mode it moves the run of siblings the selection touches
    /// (`Lists::sibling_run`) as one block, and the selection stays on it.
    ///
    /// The block and the siblings it passes swap places as two blocks of
    /// text, and the blank lines between them stay where they were. The
    /// cursor, and in Visual the anchor, follow the block on the same
    /// character.
    ///
    /// In a blockquote the moving lines leave their markers behind: each
    /// line keeps the `>` it had. A selection must stay inside the quote.
    pub(super) fn move_list_item(&mut self, down: bool, count: usize) {
        self.refresh_blocks();
        let at = self.buffer.cursor.line;
        let anchor = self.visual_anchor().map(|a| a.line);
        let quote = self.list_quote(at).or_else(|| anchor.and_then(|a| self.list_quote(a)));
        let span = |app: &Self, l: usize| Quoted::span(&app.blocks.kinds, l);
        if quote.is_some() && anchor.is_some_and(|a| span(self, a) != span(self, at)) {
            return self.notify("selection leaves the quote", FlashKind::Error);
        }
        match quote {
            Some(q) => self.in_quote(q, |app| app.move_list_item_in(down, count)),
            None => self.move_list_item_in(down, count),
        }
    }

    fn move_list_item_in(&mut self, down: bool, count: usize) {
        self.refresh_blocks();
        let lists = Lists::new(&self.buffer, &self.blocks.kinds, self.config.editor.tab_width);
        let at = self.buffer.cursor;
        let anchor = self.visual_anchor();
        // `run`: the item lines of the first and last item that move;
        // `item`: the lines they span, children included.
        let found = match anchor {
            None => lists.item_bounds(at.line).map(|b| ((b.0, b.0), b)).ok_or(RunError::NotInList),
            Some(a) => lists
                .sibling_run(a.line.min(at.line), a.line.max(at.line))
                .and_then(|run| {
                    let end = lists.item_bounds(run.1).ok_or(RunError::NotInList)?.1;
                    Ok((run, (run.0, end)))
                }),
        };
        let (run, item) = match found {
            Ok(found) => found,
            Err(RunError::NotInList) => return self.notify("not in a list", FlashKind::Error),
            Err(RunError::NoItem) => {
                return self.notify("selection touches no item", FlashKind::Error);
            }
            Err(RunError::TwoLists) => {
                return self.notify("selection spans two lists", FlashKind::Error);
            }
        };
        // The far end of the siblings passed over.
        let step = |line: usize| match down {
            true => lists.next_sibling_bounds(line),
            false => lists.prev_sibling_bounds(line),
        };
        let Some(near) = step(if down { run.1 } else { run.0 }) else {
            let why = if down { "last item" } else { "first item" };
            return self.notify(why, FlashKind::Error);
        };
        let mut far = near;
        for _ in 1..count {
            match step(far.0) {
                Some(b) => far = b,
                None => break,
            }
        }
        let past = if down { (near.0, far.1) } else { (far.0, near.1) };
        let start = list_starts(&lists, &[item.0]).first().map(|(_, n)| *n);
        // Each end's line length, to follow a renumber that widens it.
        let width = |c: Cursor| self.buffer.line_len(c.line) as isize;
        let (cursor_was, anchor_was) = (width(at), anchor.map(width));

        // `first`, the gap, then `second` become `second`, the gap, `first`.
        let (first, second) = if down { (item, past) } else { (past, item) };
        let lines = |(a, b): (usize, usize)| (a..=b).map(|l| self.buffer.line_text(l)).collect::<Vec<_>>();
        let gap: Vec<String> = (first.1 + 1..second.0).map(|l| self.buffer.line_text(l)).collect();
        let swapped = [lines(second), gap.clone(), lines(first)].concat().join("\n");

        let from = self.buffer.rope.line_to_char(first.0);
        let to = self.buffer.char_index(Cursor::new(second.1, self.buffer.line_len(second.1)));
        self.buffer.delete_chars(from, to);
        self.buffer.insert_str(Cursor::new(first.0, 0), &swapped);

        let new_start = if down { first.0 + (second.1 - second.0 + 1) + gap.len() } else { first.0 };
        let new_end = new_start + (item.1 - item.0);
        // Its own list, counting from where it started — the other lists the
        // two blocks hold moved whole, so their numbers are still in order.
        if self.config.editor.list_renumber && start.is_some() {
            self.refresh_blocks();
            let lists = Lists::new(&self.buffer, &self.blocks.kinds, self.config.editor.tab_width);
            let edits = lists.renumber(new_start, start);
            self.apply_renumber(edits);
        }
        // An end inside the block moves with its line, and its column with the
        // line's text, which only changed if its number did. An end on a
        // blank line outside it lands on the block's edge.
        let follow = |buffer: &Buffer, c: Cursor, was: isize| {
            if c.line < item.0 {
                Cursor::new(new_start, 0)
            } else if c.line > item.1 {
                Cursor::new(new_end, buffer.line_len(new_end).saturating_sub(1))
            } else {
                let line = new_start + (c.line - item.0);
                let moved = buffer.line_len(line) as isize - was;
                Cursor::new(line, (c.col as isize + moved).max(0) as usize)
            }
        };
        self.buffer.cursor = follow(&self.buffer, at, cursor_was);
        if let (Some(a), Some(was)) = (anchor, anchor_was) {
            self.anchor = Some(follow(&self.buffer, a, was));
        }
    }

    /// `move_lines_down` / `move_lines_up`: the selected lines (the cursor's
    /// line outside Visual) swap with the `count` lines past them, like Vim's
    /// `:'<,'>m '>+1 | gv`. Both ends of the selection move with the text, so
    /// it stays selected for the next press, and each press is its own undo
    /// step because every Visual key opens one. A count reaching past the
    /// buffer's end goes as far as it can; none to go at all is refused.
    pub(super) fn move_lines(&mut self, down: bool, count: usize) {
        let cur = self.buffer.cursor;
        let anchor = self.visual_anchor();
        let other = anchor.unwrap_or(cur);
        // `sync_after_input` keeps the anchor inside the text between keys,
        // but not between the keys of a `.` replay, where an edit can shorten
        // the text under it.
        let last = self.buffer.last_line();
        let (top, bot) = (cur.line.min(other.line).min(last), cur.line.max(other.line).min(last));
        let room = if down { self.buffer.last_line() - bot } else { top };
        let n = count.min(room);
        if n == 0 {
            let why = if down { "last line" } else { "first line" };
            return self.notify(why, FlashKind::Error);
        }
        // `first` then `second` become `second` then `first`.
        let (first, second) = if down { ((top, bot), (bot + 1, bot + n)) } else { ((top - n, top - 1), (top, bot)) };
        let lines = |(a, b): (usize, usize)| (a..=b).map(|l| self.buffer.line_text(l)).collect::<Vec<_>>();
        let swapped = [lines(second), lines(first)].concat().join("\n");

        let from = self.buffer.rope.line_to_char(first.0);
        let to = self.buffer.char_index(Cursor::new(second.1, self.buffer.line_len(second.1)));
        self.buffer.delete_chars(from, to);
        self.buffer.insert_str(Cursor::new(first.0, 0), &swapped);

        let line = |l: usize| if down { l + n } else { l - n };
        self.buffer.cursor = Cursor::new(line(cur.line), cur.col);
        self.anchor = anchor.map(|a| Cursor::new(line(a.line.min(last)), a.col));
    }

    /// Rewrite the ordinals `edits` name. Each is on a line of its own and
    /// leaves the line count alone, so the order they go in does not matter.
    fn apply_renumber(&mut self, edits: impl IntoIterator<Item = list::Renumber>) {
        for r in edits {
            let start = self.buffer.char_index(Cursor::new(r.line, r.cols.start));
            self.buffer.delete_chars(start, start + r.cols.len());
            self.buffer.insert_str(Cursor::new(r.line, r.cols.start), &r.number);
        }
    }

    /// `>al` / `<al` on the item under the cursor, from any mode — the
    /// `list_indent` / `list_outdent` actions and Insert-mode Tab.
    pub(super) fn shift_list_item(&mut self, outdent: bool) {
        match self.list_quote(self.buffer.cursor.line) {
            Some(q) => self.in_quote(q, |app| app.shift_list_item_in(outdent)),
            None => self.shift_list_item_in(outdent),
        }
    }

    fn shift_list_item_in(&mut self, outdent: bool) {
        self.refresh_blocks();
        let lists = Lists::new(&self.buffer, &self.blocks.kinds, self.config.editor.tab_width);
        match lists.item_bounds(self.buffer.cursor.line) {
            Some((s, e)) => self.shift_list_in(outdent, false, s, e),
            None => self.notify("not in a list", FlashKind::Error),
        }
    }

    /// `:fixlist` / `fix_list`: re-indent the list under the cursor so that
    /// CommonMark tools read it the way Shoin shows it (`Lists::realign`).
    /// One undo step; the cursor stays on the same character of text.
    ///
    /// In Visual it re-indents every list the selection touches: each
    /// touched line's top-level list, once, all in the same undo step, and
    /// Visual ends as after `>`. A list inside a blockquote is re-indented
    /// behind its markers.
    pub(super) fn fix_list(&mut self) {
        self.fix_list_in(None);
    }

    /// `fix_list` over every list lines `lines` touch, the first and last
    /// line of a range typed before `:fixlist` (`:'<,'>fixlist` from Visual).
    pub(super) fn fix_list_in(&mut self, lines: Option<(usize, usize)>) {
        self.refresh_blocks();
        let at = self.buffer.cursor;
        let visual = self.visual_anchor().map(|a| (a.line, at.line)).or(lines);
        let (top, bot) = visual.map_or((at.line, at.line), |(a, b)| (a.min(b), a.max(b)));
        let bot = bot.min(self.buffer.last_line());
        let (tw, math) = (self.config.editor.tab_width, self.config.markdown.math);

        // Every quote the selection touches, with its view's kinds.
        let mut quotes: Vec<(Quoted, BlockCache)> = Vec::new();
        for l in top..=bot {
            if quotes.iter().all(|(q, _)| !q.contains(l)) {
                if let Some(q) = Quoted::around(&self.buffer, &self.blocks.kinds, l, tw) {
                    let cache = BlockCache::build(&q.view, math, tw);
                    quotes.push((q, cache));
                }
            }
        }
        // Each touched list's plan, in document lines. A line in a quote
        // belongs to the quote's lists when it is in one, else to the
        // document's (a quote inside an item belongs to the item).
        let mut plans: Vec<(Option<usize>, list::Realign)> = Vec::new();
        {
            let doc = Lists::new(&self.buffer, &self.blocks.kinds, tw);
            let views: Vec<Lists> = quotes.iter().map(|(q, c)| Lists::new(&q.view, &c.kinds, tw)).collect();
            let mut seen = std::collections::BTreeSet::new();
            for l in top..=bot {
                let quoted = quotes.iter().position(|(q, _)| q.contains(l)).filter(|&i| {
                    let q = &quotes[i].0;
                    views[i].in_list(q.view_line(l))
                });
                let (lists, line) = match quoted {
                    Some(i) => (&views[i], quotes[i].0.view_line(l)),
                    None => (&doc, l),
                };
                let Some(first) = lists.list_top(line) else { continue };
                if !seen.insert((quoted, first)) {
                    continue;
                }
                let Some(mut plan) = lists.realign(line, math) else { continue };
                if let Some(i) = quoted {
                    let q = &quotes[i].0;
                    for (line, _) in plan.lines.iter_mut() {
                        *line = q.doc_line(*line);
                    }
                    for line in plan.skipped.iter_mut() {
                        *line = q.doc_line(*line);
                    }
                }
                plans.push((quoted, plan));
            }
        }
        if visual.is_some() {
            self.end_visual();
        }
        if plans.is_empty() {
            return self.notify("not in a list", FlashKind::Error);
        }
        let mut skipped_lines: Vec<usize> = plans.iter().flat_map(|(_, p)| p.skipped.iter().copied()).collect();
        skipped_lines.sort_unstable();
        let moves: usize = plans.iter().map(|(_, p)| p.lines.len()).sum();
        let skipped = match skipped_lines.as_slice() {
            [] => String::new(),
            lines => {
                let at: Vec<String> = lines.iter().map(|l| (l + 1).to_string()).collect();
                let (items, them) = if lines.len() == 1 { ("item", "it") } else { ("items", "them") };
                format!(
                    "left {} {items} as written (line{} {}): moving {them} would change how Shoin shows the list",
                    lines.len(),
                    if lines.len() == 1 { "" } else { "s" },
                    at.join(", ")
                )
            }
        };
        if moves == 0 {
            let lined = if plans.len() == 1 { "list already lined up" } else { "lists already lined up" };
            return match skipped.is_empty() {
                true => self.notify(lined, FlashKind::Info),
                false => self.notify(skipped, FlashKind::Info),
            };
        }
        let at = self.buffer.cursor;
        let before = self.buffer.line_len(at.line) as isize;
        // One undo step. Bound in Insert, it is a step of its own inside the
        // session, as a paste is, and leaves the session's grouping alone.
        let inserting = matches!(self.mode, Mode::Insert);
        if inserting {
            self.coalesce_insert(true);
        } else {
            self.buffer.history.begin_group(Some(at));
        }
        for (quoted, plan) in &plans {
            for &(line, cols) in &plan.lines {
                match quoted {
                    Some(i) => {
                        let q = &quotes[*i].0;
                        let text = q.base_text(line).trim_start_matches([' ', '\t']);
                        let new = q.rewrite(line, &format!("{}{text}", " ".repeat(cols)));
                        self.replace_line_text(line, &new);
                    }
                    None => {
                        let start = self.buffer.rope.line_to_char(line);
                        let ws = leading_ws_chars(&self.buffer.line_text(line));
                        self.buffer.delete_chars(start, start + ws);
                        self.buffer.insert_str(Cursor::new(line, 0), &" ".repeat(cols));
                    }
                }
            }
        }
        if inserting {
            if !self.rendered_change {
                self.buffer.history.split();
            }
        } else {
            self.buffer.history.end_group();
        }
        self.buffer.cursor = match visual {
            Some(_) => Cursor::new(top, self.first_non_blank(top)),
            None => {
                let moved = self.buffer.line_len(at.line) as isize - before;
                Cursor::new(at.line, (at.col as isize + moved).max(0) as usize)
            }
        };
        let mut msg = format!("re-indented {moves} line{}", if moves == 1 { "" } else { "s" });
        if !skipped.is_empty() {
            msg = format!("{msg}; {skipped}");
        }
        self.notify(msg, FlashKind::Info);
    }

    /// The blockquote around `line` and its view's kinds, when `line` is in a
    /// list inside it. A quote line in no list of its own (a quote inside a
    /// list item, say) is left to the document's lists.
    pub(super) fn list_quote(&mut self, line: usize) -> Option<(Quoted, BlockCache)> {
        self.refresh_blocks();
        let tw = self.config.editor.tab_width;
        let q = Quoted::around(&self.buffer, &self.blocks.kinds, line, tw)?;
        let cache = BlockCache::build(&q.view, self.config.markdown.math, tw);
        let inside = Lists::new(&q.view, &cache.kinds, tw).in_list(q.view_line(line));
        inside.then_some((q, cache))
    }

    /// Run `f`, a list command, on a quote's view: the buffer and its block
    /// kinds are swapped for the view's while it runs, so the command sees a
    /// plain list. Then each changed line goes back behind its own markers,
    /// and the cursor and anchor follow it.
    fn in_quote<T>(&mut self, (mut q, cache): (Quoted, BlockCache), f: impl FnOnce(&mut Self) -> T) -> T {
        let mut view = std::mem::replace(&mut q.view, Buffer::empty());
        view.cursor = q.to_view(self.buffer.cursor);
        let anchor = self.anchor;
        let doc = std::mem::replace(&mut self.buffer, view);
        let blocks = std::mem::replace(&mut self.blocks, cache);
        self.anchor = anchor.filter(|a| q.contains(a.line)).map(|a| q.to_view(a));
        let out = f(self);
        let view_anchor = self.anchor;
        q.view = std::mem::replace(&mut self.buffer, doc);
        self.blocks = blocks;
        let view_cursor = q.view.cursor;

        let rewrites = q.rewrites();
        if !rewrites.is_empty() {
            let open = !self.buffer.history.is_grouping() && !matches!(self.mode, Mode::Insert);
            if open {
                let at = self.buffer.cursor;
                self.buffer.history.begin_group(Some(at));
            }
            for (line, text) in rewrites {
                self.replace_line_text(line, &text);
            }
            if open {
                self.buffer.history.end_group();
            }
        }
        let back = |app: &Self, c: Cursor| q.to_doc(c, &app.buffer.line_text(q.doc_line(c.line)));
        self.buffer.cursor = back(self, view_cursor);
        self.anchor = match anchor {
            // Outside the quote the view never had it: it stays, unless the
            // command ended Visual.
            Some(a) if !q.contains(a.line) => matches!(self.mode, Mode::Visual | Mode::VisualLine).then_some(a),
            _ => view_anchor.map(|a| back(self, a)),
        };
        out
    }

    /// Make line `line` read `text`, changing only the chars between the
    /// part they share at the start and the part they share at the end.
    fn replace_line_text(&mut self, line: usize, text: &str) {
        let old: Vec<char> = self.buffer.line_text(line).chars().collect();
        let new: Vec<char> = text.chars().collect();
        let pre = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
        let suf = old[pre..]
            .iter()
            .rev()
            .zip(new[pre..].iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        let base = self.buffer.rope.line_to_char(line);
        if old.len() - suf > pre {
            self.buffer.delete_chars(base + pre, base + old.len() - suf);
        }
        let mid: String = new[pre..new.len() - suf].iter().collect();
        if !mid.is_empty() {
            self.buffer.insert_str(Cursor::new(line, pre), &mid);
        }
    }

    /// The `l` and `L` objects on a list inside a blockquote: `None` when
    /// the cursor is in no such list, else what the object resolves to, in
    /// document lines.
    #[allow(clippy::type_complexity)]
    pub(super) fn quote_list_object(&mut self, obj: char, around: bool) -> Option<Option<(Cursor, Cursor, bool)>> {
        let (mut q, cache) = self.list_quote(self.buffer.cursor.line)?;
        q.view.cursor = q.to_view(self.buffer.cursor);
        let lists = Lists::new(&q.view, &cache.kinds, self.config.editor.tab_width);
        let Some(range) = object::resolve(&q.view, &lists, obj, around).filter(|r| r.end > r.start) else {
            return Some(None);
        };
        let s = q.doc_line(q.view.rope.char_to_line(range.start));
        let e = q.doc_line(q.view.rope.char_to_line(range.end - 1));
        Some(Some((Cursor::new(s, 0), Cursor::new(e, self.buffer.line_len(e)), true)))
    }

    /// What Enter opens the next line with on an item of a list inside a
    /// blockquote: the line's markers, then the item's continuation.
    pub(super) fn quote_list_continuation(&mut self, line: usize) -> Option<String> {
        let (q, cache) = self.list_quote(line)?;
        let v = q.view_line(line);
        let Some(BlockKind::ListItem { marker, checked, .. }) = cache.kinds.get(v) else {
            return None;
        };
        Some(format!("{}{}", q.markers(line), list_continuation(&q.view.line_text(v), *marker, *checked)))
    }

    /// Whether Insert-mode Tab acts on a list item: `editor.list_tab` is on
    /// and the cursor is on an item's own line. A continuation line, or any
    /// other, keeps the plain Tab.
    pub(super) fn list_tab_applies(&mut self) -> bool {
        if !self.config.editor.list_tab {
            return false;
        }
        let line = self.buffer.cursor.line;
        if let Some((q, cache)) = self.list_quote(line) {
            return matches!(cache.kinds.get(q.view_line(line)), Some(BlockKind::ListItem { .. }));
        }
        matches!(self.blocks.kinds.get(line), Some(BlockKind::ListItem { .. }))
    }

    /// Put every ordered level containing one of `lines` back in sequence
    /// after `moved` (an item line) changed level. Lines outside a list, and
    /// bullet lists, are skipped.
    ///
    /// A list keeps the start number it had: `starts` are the levels as they
    /// were, and a level now counts from the old one it shares an item with —
    /// the moved item aside, since it just arrived. Sharing none, it is a
    /// sub-list the edit created, and counts from 1.
    fn renumber_lists(&mut self, lines: &[usize], starts: &[(Vec<usize>, u64)], moved: usize) {
        self.refresh_blocks();
        let lists = Lists::new(&self.buffer, &self.blocks.kinds, self.config.editor.tab_width);
        let start = |items: &[usize]| {
            starts
                .iter()
                .find(|(old, _)| old.iter().any(|i| *i != moved && items.contains(i)))
                .map_or(1, |(_, n)| *n)
        };
        // Keyed by line: two of `lines` in one level ask for the same edits.
        let edits: std::collections::BTreeMap<usize, list::Renumber> = lines
            .iter()
            .flat_map(|&l| lists.renumber(l, Some(start(&lists.level_items(l)))))
            .map(|r| (r.line, r))
            .collect();
        self.apply_renumber(edits.into_values());
    }

    /// `>`/`<` over whole lines, by one `tab_width` (Neovim's `shiftwidth`,
    /// which Shoin keeps equal to `tabstop`).
    pub(super) fn shift_lines(&mut self, l1: usize, l2: usize, outdent: bool) {
        let width = self.config.editor.tab_width.max(1);
        self.shift_lines_by(l1, l2, outdent, width, false);
    }

    /// `shift_lines` by `cols` columns, as Neovim's `>` with `shiftround`
    /// off: each line's indent is measured, moved by `cols` (not below 0)
    /// and written anew, all spaces with `expand_tab`, else tabs and then
    /// spaces for the rest.
    ///
    /// A tab in the old indent counts to its tab stop, as Neovim's
    /// `tabstop`, except on a list line (an item, or more of one, as the
    /// list parser reads it before the shift) or anywhere with `list_cols`
    /// (the list commands): there it counts as `tab_width` wherever it sits,
    /// the measure the parser nests by ([`list::indent_cols`]), so items
    /// shifted together keep their nesting. The two differ only where
    /// spaces come before a tab.
    ///
    /// Empty lines are left alone; whitespace-only lines shift too, as in
    /// Neovim.
    fn shift_lines_by(&mut self, l1: usize, l2: usize, outdent: bool, cols: usize, list_cols: bool) {
        let width = self.config.editor.tab_width.max(1);
        let l2 = l2.min(self.buffer.line_count().saturating_sub(1));
        // A shift changes no line numbers, so this holds for the whole loop.
        let in_list: Vec<bool> = if list_cols || l1 > l2 {
            Vec::new()
        } else {
            self.refresh_blocks();
            let lists = Lists::new(&self.buffer, &self.blocks.kinds, width);
            (l1..=l2).map(|l| lists.item_bounds(l).is_some()).collect()
        };
        for line in l1..=l2 {
            let text = self.buffer.line_text(line);
            if text.is_empty() {
                continue;
            }
            let ws = crate::render::markdown::block::leading_ws_chars(&text);
            let old = if list_cols || in_list[line - l1] {
                list::indent_cols(&text, width)
            } else {
                text.chars().take(ws).fold(0, |col, c| if c == '\t' { col + width - col % width } else { col + 1 })
            };
            let new = if outdent { old.saturating_sub(cols) } else { old + cols };
            let indent = if self.config.editor.expand_tab {
                " ".repeat(new)
            } else {
                format!("{}{}", "\t".repeat(new / width), " ".repeat(new % width))
            };
            if text.chars().take(ws).eq(indent.chars()) {
                continue;
            }
            let start = self.buffer.char_index(Cursor::new(line, 0));
            if ws > 0 {
                self.buffer.delete_chars(start, start + ws);
            }
            if !indent.is_empty() {
                self.buffer.insert_str(Cursor::new(line, 0), &indent);
            }
        }
    }

    /// Column of the first non-blank character on `line`.
    pub(super) fn first_non_blank(&self, line: usize) -> usize {
        self.buffer
            .line_text(line)
            .chars()
            .take_while(|c| c.is_whitespace())
            .count()
    }
}
