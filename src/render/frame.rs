//! Painting a frame. Pure: reads state, writes cells, mutates nothing.
//!
//! Build-order steps 1-3 render plain text. Markdown styling arrives in step 4
//! (block classification) and step 5 (inline), concealment in step 6 — all of
//! which slot in where the row `Span` is currently built raw.

use std::cell::{Cell, OnceCell};
use std::ops::Range;
use std::rc::Rc;

use ratatui::layout::{Alignment, Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph};
use ratatui::Frame;

use crate::app::{App, FlashKind};
use crate::finder::{Finder, VISIBLE_ROWS};
use crate::help::Help;
use crate::input::mode::{Mode, Prompt, PromptKind};
use crate::render::align::{self, TextAlign};
use crate::render::cache::RenderCache;
use crate::render::markdown::block::BlockKind;
use crate::render::pane::{EofScroll, ScrollTop};
use crate::render::splash;
use crate::render::focus::FocusRegion;
use crate::render::layout::{
    char_at_cell, char_window, display_width, expand_tabs, phase, scroll_offset, stand_in, text_width,
    text_width_from, Layout,
    VisualRow,
};
use crate::render::numbers::NumberMode;
use crate::render::theme::Color as ThemeColor;
use crate::render::theme::Style as ThemeStyle;
use crate::render::StyledSpan;
use crate::text::cursor::Cursor;
use crate::tree::{Entry, FileTree, IconKind};

/// Rows the status line occupies when visible.
pub const STATUS_ROWS: u16 = 1;

pub fn render(frame: &mut Frame, app: &App) {
    render_with_picture_height(frame, app, None);
}

/// Styled print draws into a page buffer whose height differs from the terminal.
pub(crate) fn render_with_picture_height(frame: &mut Frame, app: &App, picture_rows: Option<u16>) {
    let area = frame.area();
    // Recomputed every frame: an overlay that closed must stop withholding the
    // pictures it was covering.
    app.overlay.set(None);
    app.picture_caret.set(false);
    app.images.borrow_mut().clear();
    app.image_payloads.borrow_mut().clear();
    let cfg = &app.config;

    // Paint the theme background across the whole surface so a theme is
    // self-contained: a light theme stays light on a dark terminal (and vice
    // versa), instead of drawing its text onto the terminal's own background.
    let bg = app.theme.background.to_ratatui();
    frame.render_widget(Block::default().style(Style::default().bg(bg)), area);

    // The diff view takes over the whole surface, like help. Checked first
    // because a reader who opened it is deciding about a file, and nothing
    // underneath is worth a partial repaint behind that.
    if let Some(view) = &app.diff {
        render_diff(frame, app, view, area);
        return;
    }
    // The help overlay takes over the whole surface when open.
    if let Some(help) = &app.help {
        render_help(frame, app, help, area);
        return;
    }

    // Split off a left column for the file tree, if open. It is chrome, not a
    // view onto a document, so it sits OUTSIDE the pane tree.
    // The bottom row belongs to the status line and the hint bar across the
    // whole window, so the tree stops above it like the panes do.
    let tw = tree_width(app, area);
    if let Some(tree) = &app.tree {
        let height = area.height.saturating_sub(bottom_rows(app));
        let tree_rect = Rect { x: area.x, y: area.y, width: tw, height };
        render_tree(frame, app, tree, tree_rect);
    }
    let ea = Rect {
        x: area.x + tw,
        y: area.y,
        width: area.width.saturating_sub(tw),
        height: area.height,
    };

    // --- panes ---
    //
    // One rect per leaf of the layout tree. Each pane computes its own measure
    // and margins from its width, so a split is two narrower measures rather
    // than one measure clipped in half.
    let geo = app.layout.geometry(pane_area(app, area));
    let mut caret = None;
    let mermaid_limit = crate::render::mermaid::MAX_CACHE_ENTRIES / geo.panes.len().max(1);
    // The focused pane last: the render cache then ends the frame with its
    // row index, which is the one the next key's motion reads, so a pane of
    // another width on the same document costs that key no re-parse.
    let (focused, others): (Vec<_>, Vec<_>) = geo.panes.iter().copied().partition(|(id, _)| *id == app.focus_pane);
    for (id, rect) in others.into_iter().chain(focused) {
        let Some(pane) = app.layout.pane(id) else { continue };
        if let Some(pos) = render_pane(frame, app, pane, rect, id == app.focus_pane, mermaid_limit, picture_rows) {
            caret = Some(pos);
        }
    }
    for d in &geo.dividers {
        frame.render_widget(
            Block::default().style(
                Style::default()
                    .bg(app.theme.text_dim.to_ratatui())
                    .fg(app.theme.text_dim.to_ratatui()),
            ),
            *d,
        );
    }

    // --- status line, or the hint bar in its place ---
    //
    // One for the whole window, not one per pane: it is a transient flash, and
    // repeating it beside itself would be noise. When it has nothing to say,
    // the hint bar takes the row: the keys that matter right now.
    //
    // While a key sequence is under way (the leader, `g`, `Ctrl-w`, an
    // operator) the hints take it whatever the status has to say: the next
    // key is what matters, and entering Visual, Insert or another buffer
    // shows the status for a moment, which would hide them. The status comes
    // back when the sequence ends, if it has not faded by then.
    let hints = crate::render::hints::hints(app);
    let sequence = crate::render::hints::sequence_pending(app) && !hints.is_empty();
    let status = if cfg.status.enabled && !sequence { status_text(app) } else { None };
    // The row is a bar, in `status_bg`, whenever something is in it — so the
    // hints and a flash that replaces them sit on the same strip.
    if (status.is_some() || !hints.is_empty()) && area.height > STATUS_ROWS {
        let row = Rect { y: area.y + area.height - STATUS_ROWS, height: STATUS_ROWS, ..area };
        let bar = Style::default().bg(app.theme.status_bg.to_ratatui());
        frame.render_widget(Block::default().style(bar), row);
    }
    if status.is_none() {
        render_hint_bar(frame, app, area, ea, &hints);
    }
    if cfg.status.enabled {
        if let Some(status) = status {
            // The terminal's foreground and ANSI red in truecolour; on 16 and
            // 256 colours the theme's, which `adapt` keeps off the bar's slot.
            let theme = &app.theme;
            let style = match app.flash.as_ref().map(|f| &f.kind) {
                Some(FlashKind::Error) if theme.message_error_fg == ThemeColor::None => Style::default().fg(Color::Red),
                Some(FlashKind::Error) => Style::default().fg(theme.message_error_fg.to_ratatui()),
                _ if theme.message_fg == ThemeColor::None => Style::default().add_modifier(Modifier::DIM),
                _ => Style::default().fg(theme.message_fg.to_ratatui()).add_modifier(Modifier::DIM),
            };
            let lay = Layout::compute(&cfg.layout, ea.width, ea.height, STATUS_ROWS);
            let status_area = Rect {
                x: ea.x + lay.margin_left,
                y: ea.y + ea.height.saturating_sub(STATUS_ROWS),
                width: lay.measure,
                height: STATUS_ROWS,
            };
            // Elide rather than let ratatui cut the tail off silently. A
            // clipped message looks like a finished one, and the half that
            // gets lost is the end — which for an error is the half that says
            // what to do about it.
            let status = elide(&status, lay.measure as usize);
            // A message can quote the document, or name a file.
            let line = Line::from(screen_spans(&status, style)).right_aligned();
            frame.render_widget(Paragraph::new(line), status_area);
        }
    }

    // --- caret ---
    //
    // The finder overlay outranks everything — it takes all input while it is
    // open. Otherwise: the tree owns the caret when it has focus (set in
    // `render_tree`), Command and Search modes put it in the spotlight box, and
    // failing all that it sits where the focused pane put it.
    let tree_focused = app.tree.as_ref().is_some_and(|t| t.focused);
    if let Some(finder) = &app.finder {
        render_finder(frame, app, finder, ea);
    } else if let Mode::Prompt(p) = &app.mode {
        // Above the tree, which is what asked the question.
        let prompt = prompt_label(app, p);
        render_command_box(frame, app, p.kind.title(), &prompt, &p.input, ea);
    } else if tree_focused {
        app.picture_caret.set(false);
        // caret set by render_tree
    } else if let Mode::Command(buf) = &app.mode {
        render_command_box(frame, app, " command ", ":", buf, ea);
    } else if let Mode::Search { query, reverse } = &app.mode {
        let prompt = if *reverse { "?" } else { "/" };
        render_command_box(frame, app, " search ", prompt, query, ea);
    } else if let Some(prompt) = app.substitute_prompt() {
        render_command_box(frame, app, " substitute ", &prompt, "", ea);
    } else if let Some(pos) = caret {
        frame.set_cursor_position(pos);
    }
}

/// The hint bar: the keys that matter right now, in the status line's row,
/// starting where the text column starts — or further left, toward the
/// window's edge, when that is what it takes to fit: after `Space` there are
/// a dozen keys to name. Keys take the
/// colour the start screen gives its keys, what they do is dimmed, and hints
/// that still don't fit are dropped from the end rather than cut in half.
fn render_hint_bar(frame: &mut Frame, app: &App, area: Rect, ea: Rect, hints: &[crate::render::hints::Hint]) {
    if hints.is_empty() || area.height <= STATUS_ROWS {
        return;
    }
    let lay = Layout::compute(&app.config.layout, ea.width, ea.height, STATUS_ROWS);
    let sep = "  ";
    let width = |(k, d): &(String, String)| k.chars().count() + 1 + d.chars().count();
    let total: usize = hints.iter().map(width).sum::<usize>() + sep.len() * (hints.len() - 1);
    // Under the text column when the hints fit there; slid left toward the
    // window's edge (one column of air) when they don't — under the tree, if
    // it is open. The tree's own hints start at its edge, below it.
    let tree_focused = app.tree.as_ref().is_some_and(|t| t.focused);
    let preferred = if tree_focused { 1 } else { (ea.x - area.x + lay.margin_left) as usize };
    let room = area.width.saturating_sub(2) as usize;
    let left = preferred.min(room.saturating_sub(total)).max(1) as u16;
    let rect = Rect {
        x: area.x + left,
        y: area.y + area.height - STATUS_ROWS,
        width: area.width.saturating_sub(left + 1),
        height: STATUS_ROWS,
    };
    let key_style = ThemeStyle::fg(app.theme.list_bullet).to_ratatui();
    let dim = Style::default().fg(app.theme.text_dim.to_ratatui());
    let mut spans: Vec<Span> = Vec::new();
    let mut used = 0usize;
    for (i, h) in hints.iter().enumerate() {
        let gap = if i == 0 { "" } else { sep };
        let w = gap.len() + width(h);
        if used + w > rect.width as usize {
            break;
        }
        used += w;
        spans.push(Span::styled(gap, dim));
        spans.push(Span::styled(h.0.clone(), key_style));
        spans.push(Span::styled(format!(" {}", h.1), dim));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), rect);
}

/// Rows kept at the bottom of the window for the status line and the hint
/// bar: one while either is on, none in zen or with both off.
pub fn bottom_rows(app: &App) -> u16 {
    let hints = app.config.hints.enabled && !app.zen_on();
    if app.config.status.enabled || hints { STATUS_ROWS } else { 0 }
}

/// The area the pane tree divides: the frame, less the tree sidebar and the row
/// the status line reserves. `App` asks for this too, so click routing and the
/// screen motions use the same geometry the renderer did.
pub fn pane_area(app: &App, area: Rect) -> Rect {
    let tw = tree_width(app, area);
    let reserved = bottom_rows(app);
    Rect {
        x: area.x + tw,
        y: area.y,
        width: area.width.saturating_sub(tw),
        height: area.height.saturating_sub(reserved),
    }
}

struct PaneView {
    cursor: Cursor,
    cursor_row: usize,
    cursor_offset: usize,
    shown_row: usize,
    preview_width: u16,
}

/// Index the pane and locate its cursor in the same rows for resize and draw.
fn sync_pane(
    app: &App, pane: &crate::render::pane::Pane, rect: Rect, lay: &Layout,
    cache: &mut RenderCache, picture_rows: Option<u16>,
) -> PaneView {
    let picture_rows = picture_rows.unwrap_or_else(|| rect.height.saturating_sub(2).min(lay.height));
    let preview_width = lay.measure.min(rect.width.saturating_sub(lay.margin_left));
    let preview_size = ratatui::layout::Size::new(preview_width, picture_rows);
    let doc = &app.docs[pane.doc];
    let focused = pane.id == app.focus_pane;
    cache.sync_doc(app, doc, pane.id, lay.measure, preview_size);

    // The focused pane follows the document's live cursor; every other pane
    // anchors on its OWN, clamped — an edit in another pane can have moved the
    // text out from under a saved position.
    let cursor = if focused {
        doc.buffer.cursor
    } else {
        let line = pane.cursor.line.min(doc.buffer.line_count().saturating_sub(1));
        Cursor::new(line, pane.cursor.col.min(doc.buffer.line_len(line)))
    };
    let (cursor_row, cursor_offset) = cache.locate(cursor.line, cursor.col);
    // An unfocused pane draws every line rendered, so the drawn row its
    // cursor was left on still stands.
    let shown_row = if focused || app.view {
        view_row(app, cache, cursor, cursor_row, app.reading_top(pane.id))
    } else {
        kept_drawn_row(cache, cursor, app.reading_top(pane.id)).unwrap_or(cursor_row)
    };
    PaneView { cursor, cursor_row, cursor_offset, shown_row, preview_width }
}

/// Keep the cursor at its previous fraction of the pane on a height
/// change. An explicit EOF scroll instead restores the missing margin.
pub(crate) fn resize_view(app: &App, pane: &crate::render::pane::Pane, rect: Rect, terminal: bool) {
    if app.view || app.config.layout.typewriter {
        return;
    }
    let lay = Layout::compute(&app.config.layout, rect.width, rect.height, 0);
    let scroll = pane.scroll.top.get();
    let fraction = app.scroll_anchors.borrow().get(&pane.id)
        .filter(|a| a.doc == pane.doc && a.row == scroll.row && a.height != lay.height && a.height > 0)
        .map(|a| (a.screen_row, usize::from(a.height)));
    if fraction.is_none() && scroll.eof.is_none_or(|e| !terminal && e.height == lay.height && e.measure == lay.measure) {
        return;
    }
    let doc = &app.docs[pane.doc];
    let mut cache = doc.cache.borrow_mut();
    let PaneView { cursor, shown_row: row, .. } = sync_pane(app, pane, rect, &lay, &mut cache, None);
    let mut previous = anchored_top(app, &cache, pane);
    // Page keys and z commands also mark their top explicit. Only a
    // view borrowing space below EOF needs the EOF resize rules.
    let end = (cache.line_rows(doc.buffer.last_line()).1 + 1).max(row + 1);
    if fraction.is_some_and(|(_, old)| previous.row + old <= end) {
        previous.eof = None;
    }
    if let Some(landing) = &mut previous.eof {
        landing.explicit = false;
        landing.height = lay.height;
        landing.measure = lay.measure;
        landing.rows = cache.total_rows();
    } else if let Some((screen_row, old)) = fraction {
        // Neovim's scroll_to_fraction measures from the middle of the row.
        let height = usize::from(lay.height).max(1);
        let offset = ((2 * screen_row + 1) * height - 1) / (2 * old);
        let start = row.saturating_sub(offset).min(end.saturating_sub(height));
        if start > 0 {
            let placement = Placement { cache: &cache, height, end: cache.total_rows(), pad: 0 };
            previous.row = placement.span(start - 1).end.min(row);
        } else {
            previous.row = 0;
        }
    }
    let top = pane_top(app, &cache, &lay, doc, cursor.line, row, previous);
    remember_top(app, &cache, pane, top, row, lay.height);
}

/// Draw one pane, returning where the caret goes if this is the focused one.
///
/// Concealment (build-order step 6). Each source line is turned into its
/// DISPLAY form: the cursor's line (and, in Visual, the whole selection)
/// renders raw 1:1; every other line has its markers hidden. Then:
///   active set (known) → wrap on display width → scroll offset
/// in that order, so a line re-expanding its markers as the cursor lands on it
/// never scrolls itself off screen.
///
/// The parse and the wrap come from the document's cache; only the rows
/// actually on screen are turned into styled spans.
fn render_pane(
    frame: &mut Frame,
    app: &App,
    pane: &crate::render::pane::Pane,
    rect: Rect,
    focused: bool,
    mermaid_limit: usize,
    picture_rows: Option<u16>,
) -> Option<Position> {
    let cfg = &app.config;
    let bg = app.theme.background.to_ratatui();
    let doc = app.docs.get(pane.doc)?;

    // The status line already has its row reserved out of `pane_area`.
    let mut lay = Layout::compute(&cfg.layout, rect.width, rect.height, 0);
    // Zero when numbers are off, or when the margin has no room for them —
    // `align = "left"`'s fixed 2-column margin, say — in which case the pane
    // simply goes without rather than drawing into the text.
    let numbers = app.numbers;
    lay.number_gutter = number_gutter_width(numbers, doc.buffer.line_count(), lay.margin_left);

    let mut cache = doc.cache.borrow_mut();
    let PaneView { cursor, cursor_row, cursor_offset, shown_row, preview_width } =
        sync_pane(app, pane, rect, &lay, &mut cache, picture_rows);
    let scroll = pane_top(app, &cache, &lay, doc, cursor.line, shown_row, anchored_top(app, &cache, pane));
    let top = scroll.row;
    // Persist the computed top, not just the value this frame drew: without
    // this, `scroll_offset`'s "stay put unless the cursor leaves the padded
    // zone" check always sees a stale baseline and re-derives from scratch
    // every frame, which reads as the viewport jumping around on navigation
    // instead of scrolling smoothly.
    remember_top(app, &cache, pane, scroll, shown_row, lay.height);

    // Undoing the first insertion can bring the start screen back.
    // Keep the empty buffer's view current even when we hide its caret.
    if splash::active(app) {
        splash::render(frame, app, rect);
        return None;
    }

    cache.request_mermaid(app, doc, top..top + usize::from(lay.height), mermaid_limit);

    let text_area = Rect {
        x: rect.x + lay.margin_left,
        y: rect.y + lay.top,
        width: lay.measure,
        height: lay.height,
    };

    // Rows of one line are contiguous, so one materialized DisplayLine serves
    // every row it wrapped into. Each row is drawn on its own so the active
    // line can hang its revealed markers into the reserved gutter.
    // Its chars are collected once too: each row is a window into them, and a
    // long line wraps to many rows.
    let mut current: Option<(usize, Rc<Shown>)> = None;
    // The lines this pane's closed folds hide, to say how many after each
    // fold's line. Folds only: a laid-out display block hides lines too, but
    // they are not folded, and `j` steps through them.
    let folded = cache.folded().clone();
    // The cursor line's chars, kept when the loop moves past it, for placing
    // the caret below without collecting the line a second time.
    let mut cursor_chars: Option<Rc<Shown>> = None;
    let mut leave = |current: &mut Option<(usize, Rc<Shown>)>| {
        if let Some((l, shown)) = current.take() {
            if l == cursor.line {
                cursor_chars = Some(shown);
            }
        }
    };
    for (i, row) in (top..top + lay.height as usize)
        .filter_map(|r| cache.row(r))
        .enumerate()
    {
        // Line spacing: a row with no line behind it. It is
        // painted rather than skipped so it takes the pane's background —
        // skipping it would leave whatever the last frame drew there — and it
        // deliberately gets no fence slab or bar, because `spacer_rows` never
        // puts one inside a fence.
        if row.is_spacer() {
            let r = Rect { x: text_area.x, y: text_area.y + i as u16, width: lay.measure, height: 1 };
            frame.render_widget(Paragraph::new("").style(Style::default().bg(bg)), r);
            leave(&mut current);
            continue;
        }

        // A transcluded row has no text in this rope, so it is drawn from the
        // expansion the cache captured rather than from a `DisplayLine`.
        if let Some(index) = row.embedded() {
            let r = Rect {
                x: text_area.x,
                y: text_area.y + i as u16,
                width: preview_width,
                height: 1,
            };
            // A laid-out display block's rows aren't in the rope either.
            if let Some((pad, text)) = cache.display_row(row.line(), index) {
                if cache.is_mermaid_diagram(row.line()) {
                    let mut spans = diagram_spans(app, text, usize::from(r.width).saturating_sub(pad));
                    spans.insert(0, Span::raw(" ".repeat(pad)));
                    frame.render_widget(Paragraph::new(Line::from(spans)).style(Style::default().bg(bg)), r);
                } else {
                    render_display_row(frame, app, pad, text, r, bg);
                }
                leave(&mut current);
                continue;
            }
            if let Some(status) = cache.diagram_status(row.line()) {
                render_diagram_status_row(frame, app, status, r, bg);
                leave(&mut current);
                continue;
            }
            let view = (text_area.y, text_area.y + lay.height);
            if let Some((pic, pad)) = cache.mermaid_picture_box(row.line()) {
                let picture_rect = Rect { x: r.x + pad, width: r.width - pad, ..r };
                let mut spans = picture_spans(
                    app, pic, row.line(), 0, index, picture_rect, view, frame.area().width, "Mermaid diagram",
                );
                spans.insert(0, Span::raw(" ".repeat(usize::from(pad))));
                frame.render_widget(Paragraph::new(Line::from(spans)).style(Style::default().bg(bg)), r);
            } else {
                render_embed_row(frame, app, &cache, row.line(), index, r, view, bg);
            }
            leave(&mut current);
            continue;
        }
        let is_first_row = current.as_ref().is_none_or(|(l, _)| *l != row.line());
        if is_first_row {
            leave(&mut current);
            let window = || {
                let last = cache.line_rows(row.line()).1.min(top + lay.height as usize - 1);
                let end = (top + i..=last).rev().filter_map(|r| cache.row(r))
                    .find(|r| r.line() == row.line() && r.editable && !r.is_spacer())
                    .map_or(row.end_col, |r| r.end_col);
                row.start_col..end
            };
            current = Some((row.line(), display_line_of(app, doc, &cache, row.line(), focused, window)));
        }
        let (_, shown) = current.as_ref().unwrap();
        let chars = &shown.chars;
        let start = row.start_col - shown.start;
        let end = row.end_col - shown.start;
        let mut spans = window_spans(chars, &shown.line.spans, start, end);
        let at = shown.row_phase(start, end, cfg.editor.tab_width);
        let left = line_left(app, &cache, &lay, row.line(), row.start_col);
        // A wrapped list continuation is pushed right to sit under the item's
        // content; the cache already wrapped it at the narrower width.
        let hang = hang_x(app, &cache, &lay, &row);
        let r = Rect {
            x: rect.x + left + hang,
            y: text_area.y + i as u16,
            width: lay.margin_left + lay.measure - left - hang,
            height: 1,
        };
        // A fenced row's slab is painted by the ROW, not by its spans: the
        // spans stop where the code does, and the background must be flat
        // across the whole measure: the slab is what makes the block read as code.
        let fenced = in_fence(&cache, row.line());
        let row_bg = if fenced { app.theme.code_bg.to_ratatui() } else { bg };

        // `text_align` shapes how each row sits WITHIN the column — a
        // different axis from the column's own placement (`layout.align`,
        // handled by `lay.margin_left` already). It never touches a fenced
        // code row (columns are code) or a table row (its `|`s are the
        // author's own layout, already left as `no_wrap`).
        let table = matches!(doc.blocks.kinds.get(row.line()), Some(BlockKind::Table));
        let is_last_row = row.end_col >= shown.len;
        let align = row_align(app.text_align, fenced || table, is_last_row);
        let mut alignment = None;
        match align {
            TextAlign::Left => {}
            TextAlign::Center => alignment = Some(Alignment::Center),
            TextAlign::Right => alignment = Some(Alignment::Right),
            TextAlign::Justified => {
                let row_text = char_window(chars, start, end);
                let gaps = align::justify_gaps(&row_text, at, r.width, cfg.editor.tab_width);
                if !gaps.is_empty() {
                    spans = stretch_spans(spans, &gaps);
                }
            }
        }
        // A closed fold's line ends by saying what it stands for. Past a row
        // that fills the measure it is clipped, like any overflow.
        if is_last_row {
            if let Some(run) = folded.run(row.line() + 1) {
                spans.push(Span::styled(fold_label(run.len()), Style::default().fg(app.theme.text_dim.to_ratatui())));
            }
        }
        // Last, after the stretch, which counts one char per char.
        let row_chars = &chars[start.min(chars.len())..end.min(chars.len())];
        let mut line = Line::from(tabs_as_spaces(spans, row_chars, at, cfg.editor.tab_width));
        if let Some(a) = alignment {
            line = line.alignment(a);
        }
        frame.render_widget(Paragraph::new(line).style(Style::default().bg(row_bg)), r);
        // A selected line break is one selected cell after the line's last
        // character, as Neovim draws it, and so is one a search match or the
        // match `:s///c` asks about takes; the selection is drawn over both,
        // as it is over the text. Not over a closed fold's label, and not
        // past the pane when the row fills it.
        let folded_after = folded.run(row.line() + 1).is_some();
        let break_style = if !is_last_row || folded_after {
            None
        } else if focused && (selects_line_break(app, row.line()) || app.substitute_takes_line_break(row.line())) {
            Some(app.theme.selected(Style::default()))
        } else if app.search_takes_line_break(doc, row.line()) {
            let theme = &app.theme;
            let style = Style::default().bg(theme.search_match.to_ratatui());
            Some(if theme.search_match_fg == ThemeColor::None {
                style
            } else {
                style.fg(theme.search_match_fg.to_ratatui())
            })
        } else {
            None
        };
        if let Some(style) = break_style {
            let tw = cfg.editor.tab_width;
            let width = text_width_from(&char_window(chars, start, end), at, tw);
            let shift = match align {
                TextAlign::Center | TextAlign::Right => align::align_offset(align, width, r.width),
                TextAlign::Left | TextAlign::Justified => 0,
            };
            let x = usize::from(r.x) + usize::from(shift) + usize::from(width);
            if x < usize::from(rect.right()) {
                let cell = Rect { x: x as u16, y: r.y, width: 1, height: 1 };
                frame.render_widget(Paragraph::new(" ").style(style), cell);
            }
        }
        if fenced {
            render_fence_bar(frame, app, r);
        }
        // Put the number immediately before the first row's adjusted left
        // edge, if the whole number fits before it.
        if lay.number_gutter > 0 && is_first_row && lay.number_gutter <= left {
            let gutter = Rect {
                x: rect.x + left - lay.number_gutter,
                y: text_area.y + i as u16,
                width: lay.number_gutter - 1,
                height: 1,
            };
            render_line_number(frame, app, gutter, numbers, row.line(), cursor.line, &folded);
        }
    }

    leave(&mut current);
    render_scroll_hint(frame, app, rect, &text_area, top, cache.total_rows());

    // Read-only mode has no caret: every line is concealed, so a column in
    // the source does not name a cell on screen, and there is nothing to type.
    if !focused || app.view {
        return None;
    }
    if let Some((line, index)) = drawn_row(&cache, shown_row) {
        if app.cursor_line_rendered() {
            let y = shown_row.checked_sub(top)?;
            if y >= usize::from(lay.height) {
                return None;
            }
            let y = text_area.y + y as u16;
            if let Some(picture) = app.images.borrow().iter().find(|picture| {
                picture.line == line && text_area.x <= picture.x && picture.x < text_area.right()
                    && (picture.y..picture.y.saturating_add(picture.shown)).contains(&y)
            }) {
                app.picture_caret.set(true);
                return Some(Position::new(picture.x, y));
            }
            let pad = cache.display_row(line, index).map_or(0, |(pad, _)| pad as u16);
            return Some(Position::new(text_area.x + pad, y));
        }
    }
    let screen_row = cursor_row.saturating_sub(top);
    if screen_row >= lay.height as usize {
        return None;
    }
    let vr = cache.row(cursor_row);
    let row_start = vr.map(|r| r.start_col).unwrap_or(0);
    let row_end = vr.map(|r| r.end_col).unwrap_or(0);
    let hang = vr.map(|r| hang_x(app, &cache, &lay, &r)).unwrap_or(0);
    // The chars the loop drew the cursor's line from: its source when it is
    // shown raw, its drawn text when Normal mode renders it
    // (`App::cursor_line_rendered`), which `locate` counted the offset in.
    // It was drawn whenever its row is on screen, as it is here.
    // A long line under an overlay was drawn from a window of it; that holds
    // the caret's row whenever the row is on screen. Should it not (a caret
    // row above the view's top), the line's whole form is made again.
    let cursor_chars = match cursor_chars {
        Some(shown) if row_start < shown.start || row_end > shown.start + shown.chars.len() => {
            Some(display_line_of(app, doc, &cache, cursor.line, focused, || 0..usize::MAX))
        }
        kept => kept,
    };
    let collected;
    let shown = match &cursor_chars {
        Some(shown) => shown,
        None => {
            let source = doc.buffer.line_text(cursor.line);
            let text = match cache.entry(cursor.line).filter(|_| cache.is_concealed(cursor.line)) {
                Some(entry) => entry.cmap.display_text(&source),
                None => source,
            };
            collected = Shown::new(DisplayLine { text, spans: Vec::new() });
            &collected
        }
    };
    let line_text = &shown.chars;
    let start = row_start - shown.start;
    let end = row_end - shown.start;
    let prefix = char_window(line_text, start, start + cursor_offset);
    let at = shown.row_phase(start, end, cfg.editor.tab_width);
    let left = line_left(app, &cache, &lay, cursor.line, row_start);

    // The same alignment the render loop drew this row with, so the caret
    // lands where the text actually is under `Center`/`Right`/`Justified`.
    // `line_text` above is exactly what that loop windowed for this row.
    let table = matches!(doc.blocks.kinds.get(cursor.line), Some(BlockKind::Table));
    let fenced = in_fence(&cache, cursor.line);
    let is_last_row = row_end >= shown.len;
    let align = row_align(app.text_align, fenced || table, is_last_row);
    let row_width = lay.margin_left + lay.measure - left - hang;
    let extra = match align {
        TextAlign::Left => 0,
        TextAlign::Center | TextAlign::Right => {
            let row_text = char_window(line_text, start, end);
            align::align_offset(align, text_width_from(&row_text, at, cfg.editor.tab_width), row_width)
        }
        TextAlign::Justified => {
            let row_text = char_window(line_text, start, end);
            let gaps = align::justify_gaps(&row_text, at, row_width, cfg.editor.tab_width);
            align::justify_offset(&gaps, cursor_offset)
        }
    };
    let tw = cfg.editor.tab_width;
    // `text_width_from`'s cells, counted wide: past a huge tab they need not
    // fit a terminal column.
    let before = prefix.chars().fold(0usize, |w, c| w + crate::render::layout::cell_width_at(c, at + w, tw));
    let on_tab = line_text.get(start + cursor_offset) == Some(&'\t');
    let tab_end = if on_tab && tab_caret_at_end(app, cursor) {
        let start = at + before;
        crate::render::layout::tab_stop(start, tw).saturating_sub(1)
    } else {
        0
    };
    // Summed wide and clamped before it is a terminal column: a tab can be
    // as wide as `tab_width`, which may be past any screen.
    let x = [rect.x, left, hang, extra].iter().map(|&n| usize::from(n)).sum::<usize>() + before + tab_end;
    let x = x.min(usize::from(rect.right().saturating_sub(1))) as u16;
    Some(Position::new(x, text_area.y + screen_row as u16))
}

/// Whether the caret on a tab is drawn on its last cell rather than its
/// first, as Neovim's `getvcol` decides: in Normal mode, an operator's
/// pending motion included, yes; in Insert, where typing goes before the
/// tab, no; in Visual only when the cursor is past the anchor ('selection'
/// inclusive).
fn tab_caret_at_end(app: &App, cursor: Cursor) -> bool {
    match app.mode {
        Mode::Normal => true,
        Mode::Visual | Mode::VisualLine => app.anchor.is_some_and(|a| (a.line, a.col) < (cursor.line, cursor.col)),
        _ => false,
    }
}

/// Which row of a picture's box one row is, for drawing its outline.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Edge {
    Top,
    Middle,
    Bottom,
}

/// One row of a picture's box, as `picture_row` found it.
struct BoxRow {
    cols: u16,
    edge: Edge,
    /// The caption to write in this row, when the picture is cut off where
    /// this terminal can't show part of it and this is its first row on screen.
    label: Option<String>,
    /// In such a box, the row in the middle of the part on screen says why it
    /// is empty, so the outline reads as a placeholder rather than as a
    /// picture that failed to load: the longest of these that fits.
    hint: Option<[&'static str; 2]>,
}

/// Place a picture on its first visible row, accounting for rows clipped
/// above and below the text area.
#[allow(clippy::too_many_arguments)]
fn picture_row(
    app: &App,
    pic: &crate::transclude::preview::Picture,
    line: usize,
    first: usize,
    index: usize,
    rect: Rect,
    view: (u16, u16),
    term_cols: u16,
    caption: &str,
) -> BoxRow {
    let rows = i32::from(pic.rows);
    let at = (index - first) as i32;
    let top = rect.y as i32 - at;
    let skip = (view.0 as i32 - top).clamp(0, rows);
    let shown = ((top + rows).min(view.1 as i32) - (top + skip)).max(0);
    let lead = at == skip;
    if lead {
        if !pic.payload.is_empty() && app.image_protocol != crate::image::Protocol::None {
            app.image_payloads.borrow_mut().entry(pic.id).or_insert_with(|| pic.payload.clone());
        }
        app.images.borrow_mut().push(crate::render::Placement {
            x: rect.x,
            y: rect.y,
            cols: pic.cols,
            rows: pic.rows,
            skip: skip as u16,
            shown: shown as u16,
            line,
            index: first,
            id: pic.id,
        });
    }
    // Kitty draws the part of a picture that is on screen; iTerm2's protocol
    // can only draw a whole one, so a cut-off box there shows its outline and
    // caption until it is all on screen again. Cut off at the side, a picture
    // is not drawn by either, and its box stays as it is.
    let cut = skip > 0 || shown < rows;
    let crops = app.image_protocol == crate::image::Protocol::Kitty;
    let side = rect.x.saturating_add(pic.cols) > term_cols;
    let outlined = cut
        && !crops
        && !side
        && app.image_protocol != crate::image::Protocol::None
        && !pic.payload.is_empty();
    // `Some` turns the outline on for every row of the box; the caption itself
    // goes on its first row on screen.
    let label = outlined.then(|| if lead { caption.to_string() } else { String::new() });
    // Not on the caption's row, and not on an edge, which is a rule.
    let mid = skip + shown / 2;
    let hint = (outlined && at == mid && at != skip && at > 0 && at < rows - 1).then(|| {
        if rows > i32::from(view.1) - i32::from(view.0) {
            ["too tall to show on this screen", "too tall to show"]
        } else {
            ["shown once it is all on screen", "shown when whole"]
        }
    });
    let edge = if at == 0 {
        Edge::Top
    } else if at == rows - 1 {
        Edge::Bottom
    } else {
        Edge::Middle
    };
    BoxRow { cols: pic.cols, edge, label, hint }
}

/// A middle row of a picture's outline, `w` cells wide, with the longest of
/// `texts` that fits centred in it, or none.
fn hint_row(w: usize, texts: [&str; 2]) -> String {
    let inner = w.saturating_sub(2);
    match texts.into_iter().find(|t| display_width(t) as usize + 2 <= inner) {
        Some(t) => {
            let left = (inner - display_width(t) as usize) / 2;
            let right = inner - left - display_width(t) as usize;
            format!("\u{2502}{}{t}{}\u{2502}", " ".repeat(left), " ".repeat(right))
        }
        None => outline_row(w, Edge::Middle, None),
    }
}

/// One row of a picture's outline, `w` cells wide, with `label` written in it
/// when there is room — the outline a terminal that can't draw pixels shows.
fn outline_row(w: usize, edge: Edge, label: Option<&str>) -> String {
    let (l, r, fill) = match edge {
        Edge::Top => ('\u{256d}', '\u{256e}', '\u{2500}'),
        Edge::Middle => ('\u{2502}', '\u{2502}', ' '),
        Edge::Bottom => ('\u{2570}', '\u{256f}', '\u{2500}'),
    };
    let inner = w.saturating_sub(2);
    let label = label.filter(|t| !t.is_empty() && inner >= 4).map(|t| elide(t, inner - 2));
    match label {
        Some(t) => {
            let rest = inner.saturating_sub(display_width(&t) as usize + 2);
            let fill = fill.to_string().repeat(rest);
            format!("{l} {t} {fill}{r}")
        }
        None => format!("{l}{}{r}", fill.to_string().repeat(inner)),
    }
}

/// Reserve the cells in a picture row, or draw an outline where the
/// terminal cannot paint its pixels.
#[allow(clippy::too_many_arguments)]
fn picture_spans(
    app: &App,
    pic: &crate::transclude::preview::Picture,
    line: usize,
    first: usize,
    index: usize,
    rect: Rect,
    view: (u16, u16),
    term_cols: u16,
    caption: &str,
) -> Vec<Span<'static>> {
    let row = picture_row(app, pic, line, first, index, rect, view, term_cols, caption);
    let pixels = app.image_protocol != crate::image::Protocol::None;
    if pixels && row.label.is_none() {
        vec![Span::raw(" ".repeat(row.cols as usize))]
    } else {
        let dim = ThemeStyle::fg(app.theme.text_dim).to_ratatui();
        let width = row.cols.min(rect.width).max(2) as usize;
        let text = match row.hint {
            Some(texts) => hint_row(width, texts),
            None => outline_row(width, row.edge, row.label.as_deref()),
        };
        vec![Span::styled(text, dim)]
    }
}

/// Keep the right-hand border of a note embed aligned by display cells.
fn framed_embed_row<'a>(
    mut spans: Vec<Span<'a>>,
    width: usize,
    used: usize,
    dim: Style,
) -> Vec<Span<'a>> {
    spans.insert(0, Span::styled("\u{2502} ", dim));
    spans.push(Span::styled(
        " ".repeat(width.saturating_sub(used + 4)) + " \u{2502}",
        dim,
    ));
    spans
}

/// One literal row of a display layout, inset by `pad` cells.
fn render_display_row(frame: &mut Frame, app: &App, pad: usize, text: &str, rect: Rect, bg: ratatui::style::Color) {
    let style = ThemeStyle { fg: app.theme.code, bg: app.theme.code_bg, attrs: Default::default() }.to_ratatui();
    let line = Line::from(vec![Span::raw(" ".repeat(pad)), Span::styled(text.to_string(), style)]);
    frame.render_widget(Paragraph::new(line).style(Style::default().bg(bg)), rect);
}

/// Keep complete graphemes and put the continuation marker in the last cell.
fn diagram_spans<'a>(app: &App, text: &'a str, cells: usize) -> Vec<Span<'a>> {
    use crate::render::mermaid::{row_prefix, row_width};

    let style = ThemeStyle { fg: app.theme.code, bg: app.theme.code_bg, attrs: Default::default() }.to_ratatui();
    if cells == 0 {
        return Vec::new();
    }
    if row_width(text) <= cells {
        return vec![Span::styled(text, style)];
    }

    let (prefix, used) = row_prefix(text, cells - 1);
    vec![
        Span::styled(prefix, style),
        Span::styled(" ".repeat(cells - used - 1), style),
        Span::styled("…", style.fg(app.theme.text_dim.to_ratatui())),
    ]
}

/// Draw a diagnostic on the page background, where the error color has contrast.
fn render_diagram_status_row(frame: &mut Frame, app: &App, text: &str, rect: Rect, bg: Color) {
    let spans = screen_spans(text, ThemeStyle::fg(app.theme.error).to_ratatui());
    frame.render_widget(Paragraph::new(Line::from(spans)).style(Style::default().bg(bg)), rect);
}

/// Draw one row of an expanded `![[…]]`.
///
/// The border and the label wear `theme.text_dim` so the embed reads as a
/// quotation rather than as this document's own text — the reader needs to know
/// at a glance which words they can edit. An unresolved embed wears
/// `theme.error`.
///
/// `view` is the text area's first row and the row past its last, which is
/// where a picture's box gets cut off.
#[allow(clippy::too_many_arguments)]
fn render_embed_row(
    frame: &mut Frame,
    app: &App,
    cache: &RenderCache,
    line: usize,
    index: usize,
    rect: Rect,
    view: (u16, u16),
    bg: ratatui::style::Color,
) {
    use crate::transclude::preview::Row;
    let Some(exp) = cache.embed(line) else {
        return;
    };
    let Some(row) = exp.rows.get(index) else {
        return;
    };
    let theme = &app.theme;
    let dim = ThemeStyle::fg(theme.text_dim).to_ratatui();
    let width = rect.width as usize;

    let framed = matches!(exp.rows.first(), Some(Row::Top(_)));
    let spans: Vec<Span> = match row {
        Row::Image(_) | Row::Reserved => {
            let Some(first) = (0..=index).rev().find(|&j| matches!(exp.rows[j], Row::Image(_))) else {
                return;
            };
            let Row::Image(pic) = &exp.rows[first] else { return };
            let (caption, indent) = match exp.rows.get(first + usize::from(pic.rows)) {
                Some(Row::Caption(text)) => (text.as_str(), 0),
                Some(Row::DiagramCaption { indent }) => ("Mermaid diagram", *indent),
                _ => ("", 0),
            };
            let room = rect.width.saturating_sub(if framed { 4 } else { 0 });
            let pad = indent + if framed { room.saturating_sub(indent + pic.cols) / 2 } else { 0 };
            let picture_rect = Rect {
                x: rect.x + pad + if framed { 2 } else { 0 },
                width: room.saturating_sub(pad),
                ..rect
            };
            let mut spans = picture_spans(app, pic, line, first, index, picture_rect, view, frame.area().width, caption);
            spans.insert(0, Span::raw(" ".repeat(usize::from(pad))));
            if framed {
                framed_embed_row(spans, width, usize::from(pad + pic.cols), dim)
            } else {
                spans
            }
        }
        Row::Diagram(text) => {
            let inner = width.saturating_sub(if framed { 4 } else { 0 });
            let spans = diagram_spans(app, text, inner);
            if framed {
                let used = crate::render::mermaid::row_width(text).min(inner);
                framed_embed_row(spans, width, used, dim)
            } else {
                spans
            }
        }
        Row::Error(text) => {
            let style = ThemeStyle::fg(theme.error).to_ratatui();
            if framed {
                let text = elide(text, width.saturating_sub(4));
                framed_embed_row(screen_spans(&text, style), width, display_width(&text) as usize, dim)
            } else {
                screen_spans(text, style)
            }
        }
        Row::DiagramCaption { .. } => {
            let caption = "Mermaid diagram";
            if framed {
                framed_embed_row(screen_spans(caption, dim), width, caption.len(), dim)
            } else {
                screen_spans(caption, dim)
            }
        }
        // A label or message can carry a file name, and a file name a separator.
        Row::Caption(text) => screen_spans(&elide(text, width), dim),
        Row::Top(label) => {
            // `\u{256d} `, ` `, at least one rule cell, and `\u{256e}` are the fixed cost; a
            // label longer than what is left is elided rather than allowed to
            // push the closing corner off the screen.
            let room = width.saturating_sub(5);
            let label = elide(label, room);
            let head = format!("\u{256d} {label} ");
            let rule = "\u{2500}".repeat(width.saturating_sub(display_width(&head) as usize + 1));
            screen_spans(&format!("{head}{rule}\u{256e}"), dim)
        }
        Row::Bottom => vec![Span::styled(
            format!(
                "\u{2570}{}\u{256f}",
                "\u{2500}".repeat(width.saturating_sub(2))
            ),
            dim,
        )],
        // Already styled and concealed, and cut from the line as it was
        // wrapped (`preview::drawn`): drawn as it is.
        Row::Body(shown, styles, at) | Row::BodyError(shown, styles, at) => {
            let bordered = app.config.transclude.border && app.embed_mode.framed();
            let mut out = if bordered {
                vec![Span::styled("\u{2502} ".to_string(), dim)]
            } else {
                Vec::new()
            };
            let chars: Vec<char> = shown.chars().collect();
            let tab = app.config.editor.tab_width;
            // The row's tabs reach the stops of the whole embedded line.
            let mut spans = window_spans(&chars, styles, 0, chars.len());
            if matches!(row, Row::BodyError(..)) {
                let fg = theme.error.to_ratatui();
                for span in &mut spans {
                    span.style = span.style.fg(fg);
                }
            }
            out.extend(tabs_as_spaces(spans, &chars, *at, tab));
            // Pad to the closing bar so the box has a straight right edge. The
            // content was wrapped to fit between the bars, so this only ever
            // adds space — but it is measured in display cells, not chars, so a
            // CJK line does not push the edge out.
            if bordered {
                let used = 2 + text_width_from(shown, *at, tab) as usize;
                out.push(Span::styled(
                    " ".repeat(width.saturating_sub(used + 2)) + " \u{2502}",
                    dim,
                ));
            }
            out
        }
    };
    frame.render_widget(
        Paragraph::new(Line::from(spans)).style(Style::default().bg(bg)),
        rect,
    );
}

/// Shorten `s` to at most `cells` display columns, marking the cut with `…`.
///
/// Counts DISPLAY width, not characters, so a CJK label is elided at the right
/// place rather than one that merely has the right number of chars.
fn elide(s: &str, cells: usize) -> String {
    if display_width(s) as usize <= cells {
        return s.to_string();
    }
    if cells <= 1 {
        return "\u{2026}".to_string();
    }
    let mut out = String::new();
    let mut w = 0usize;
    for c in s.chars() {
        let cw = display_width(&c.to_string()) as usize;
        if w + cw > cells - 1 {
            break;
        }
        out.push(c);
        w += cw;
    }
    out.push('\u{2026}');
    out
}

/// A continuation row's hanging indent, measured from the TEXT COLUMN.
///
/// `VisualRow::hanging` is what the wrapper reserved, measured from where the
/// line's first row starts. A revealed row the stable gutter moves into the
/// margin starts left of the text column, so its content does too; the
/// continuation gives back the same cells. It never hangs further than the
/// wrapper reserved, so a continuation row always fits its text.
fn hang_x(app: &App, cache: &RenderCache, lay: &Layout, row: &VisualRow) -> u16 {
    if row.hanging == 0 {
        return 0;
    }
    let left = line_left(app, cache, lay, row.line(), 0);
    row.hanging.saturating_sub(lay.margin_left.saturating_sub(left))
}

/// Whether this line belongs to a fenced code block — its delimiters included,
/// so the slab and the bar run the block's whole height rather than stopping a
/// row short at each end.
fn in_fence(cache: &RenderCache, line: usize) -> bool {
    cache.entry(line).is_some_and(|e| {
        matches!(
            e.block,
            BlockKind::FenceOpen(_) | BlockKind::FenceBody { .. } | BlockKind::FenceClose
        )
    })
}

/// Columns the line-number gutter reserves — digits for the largest number it
/// could show, plus one column of air before the text — zero when numbers are
/// off, or when the margin has no room for them, so a narrow pane (or
/// `align = "left"`'s fixed 2-column margin) simply goes without rather than
/// drawing into the text.
fn number_gutter_width(mode: NumberMode, line_count: usize, margin_left: u16) -> u16 {
    if !mode.is_on() {
        return 0;
    }
    let digits = line_count.max(1).to_string().len() as u16;
    if digits < margin_left { digits + 1 } else { 0 }
}

/// The line-number gutter, right-aligned against the text column with one
/// blank column of air before it. Only the row that STARTS a buffer line
/// gets one — a wrapped continuation carries no number, the way a reader
/// wrapping their eyes down a paragraph in Vim finds it blank too.
fn render_line_number(
    frame: &mut Frame,
    app: &App,
    gutter: Rect,
    mode: NumberMode,
    line: usize,
    cursor_line: usize,
    folded: &crate::render::hidden::Hidden,
) {
    // Relative numbers count what `j` and `k` count: a closed fold is one line.
    let n = if mode == NumberMode::Relative {
        let (a, b) = (line.min(cursor_line), line.max(cursor_line));
        b - a - folded.count_in(a..b)
    } else {
        line + 1
    };
    let color = if line == cursor_line { app.theme.text } else { app.theme.text_dim };
    let style = Style::default()
        .fg(color.to_ratatui())
        .bg(app.theme.background.to_ratatui());
    let digits = gutter.width as usize;
    frame.render_widget(Paragraph::new(Span::styled(format!("{n:>digits$}"), style)), gutter);
}

/// The colored left gutter bar beside a fenced row.
///
/// It hangs in the LEFT MARGIN, one column outside the measure, for the same
/// reason `stable_gutter` puts revealed markers there: a bar inside the measure
/// would cost the code a column and move it relative to the prose around it.
/// Nothing is concealed to make room, so it needs no conceal map and the active
/// line keeps its 1:1 source mapping.
fn render_fence_bar(frame: &mut Frame, app: &App, row: Rect) {
    let glyph = &app.config.glyphs.fence_bar;
    if glyph.is_empty() || row.x == 0 {
        return;
    }
    let style = Style::default()
        .fg(app.theme.fence_bar.to_ratatui())
        .bg(app.theme.background.to_ratatui());
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(glyph.clone(), style))),
        Rect { x: row.x - 1, y: row.y, width: 1, height: 1 },
    );
}

/// The 1-column vertical position indicator in the right margin.
///
/// Not a scrollbar: no trough, no arrows, and it is ABSENT whenever the whole
/// document fits on screen — there is nothing to convey then, and a permanent
/// rail is chrome nobody summoned. It appears only once the text
/// overflows, which makes it read as information rather than furniture.
///
/// It sits at the pane's own right edge, so in a split each pane answers for
/// itself, and the thumb covers the visible fraction of the document.
fn render_scroll_hint(
    frame: &mut Frame,
    app: &App,
    rect: Rect,
    text_area: &Rect,
    top: usize,
    total: usize,
) {
    let glyph = &app.config.glyphs.scroll_hint;
    let height = text_area.height as usize;
    if !app.config.layout.scroll_hint || glyph.is_empty() || total <= height || height == 0 {
        return;
    }
    // A wide pane has margin to spare; a pane narrowed until the margin is gone
    // would have the hint sitting on the text, so it yields instead.
    if rect.right() <= text_area.right() {
        return;
    }

    // Thumb length is the visible fraction, floored at one row so a very long
    // document still shows something. Its offset spreads the remaining rows
    // over the scrollable range, so the last screenful lands flush at the
    // bottom instead of a row short.
    let len = ((height * height) / total).max(1).min(height);
    let span = total - height; // non-zero: the overflow test above guarantees it
    let offset = (top.min(span) * (height - len) + span / 2) / span;

    let style = Style::default().fg(app.theme.text_dim.to_ratatui());
    let thumb: Vec<Line> = (0..len)
        .map(|_| Line::from(Span::styled(glyph.clone(), style)))
        .collect();
    frame.render_widget(
        Paragraph::new(thumb),
        Rect {
            x: rect.right() - 1,
            y: text_area.y + offset as u16,
            width: 1,
            height: len as u16,
        },
    );
}

/// A row's left edge within its pane. With `layout.stable_gutter`, the raw
/// first row moves by the net difference in marker widths so its text stays
/// in place. A heading can move into the margin, and a compact quote can
/// move into the measure. Wrapped rows use their hanging indent separately.
fn line_left(app: &App, cache: &RenderCache, lay: &Layout, line: usize, start_col: usize) -> u16 {
    if !app.config.layout.stable_gutter
        || !cache.conceal_on()
        || cache.is_concealed(line)
        || start_col != 0
    {
        return lay.margin_left;
    }
    let Some(entry) = cache.entry(line) else {
        return lay.margin_left;
    };
    let shift = entry.leading_shift;
    let last_cell = lay.margin_left + lay.measure.saturating_sub(1);
    (i32::from(lay.margin_left) - shift).clamp(0, i32::from(last_cell)) as u16
}

/// The tree pane width for this frame (0 when closed), capped to half the width.
fn tree_width(app: &App, area: Rect) -> u16 {
    if app.tree.is_some() {
        crate::tree::WIDTH.min(area.width / 2)
    } else {
        0
    }
}

/// Draw the file-tree pane: a scrollable list with a right separator, the
/// selected row highlighted, and (when focused) the caret on that row.
fn render_tree(frame: &mut Frame, app: &App, tree: &FileTree, rect: Rect) {
    let theme = &app.theme;
    let block = Block::default()
        .borders(Borders::RIGHT)
        .border_style(Style::default().fg(theme.text_dim.to_ratatui()))
        .style(Style::default().bg(theme.background.to_ratatui()));
    let inner = block.inner(rect);
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let h = inner.height as usize;
    let len = tree.entries.len();
    let start = if len <= h {
        0
    } else {
        tree.selected.saturating_sub(h / 2).min(len - h)
    };
    let width = inner.width as usize;

    let mut lines: Vec<Line> = Vec::with_capacity(h);
    for (i, e) in tree.entries.iter().enumerate().skip(start).take(h) {
        lines.push(tree_row(app, tree, e, i == tree.selected, width));
    }
    frame.render_widget(
        Paragraph::new(lines).style(Style::default().bg(theme.background.to_ratatui())),
        inner,
    );

    if tree.focused {
        let row = tree.selected.saturating_sub(start);
        frame.set_cursor_position(Position::new(inner.x, inner.y + row as u16));
    }
}

/// One tree row: `│  ├╴  name`, Neo-tree style — the guide columns its
/// ancestors still occupy, an elbow into this entry, its icon, and the name.
///
/// Everything is padded out to the pane width so the selected row's background
/// covers it end to end. Names too long for the pane are cut, not wrapped: a
/// tree row is one line by definition.
fn tree_row<'a>(app: &App, tree: &FileTree, e: &Entry, selected: bool, width: usize) -> Line<'a> {
    let theme = &app.theme;
    let glyphs = &app.config.glyphs;
    let nerd = glyphs.nerd_fonts;

    let sel_bg = |s: Style| {
        if selected {
            theme.selected(s)
        } else {
            s
        }
    };

    // --- the guide columns, then the elbow into this row ---
    let mut prefix = String::new();
    for &running in &e.guides {
        prefix.push_str(if running { "│ " } else { "  " });
    }
    if e.depth > 0 {
        prefix.push_str(if e.last { "└╴" } else { "├╴" });
    }

    // --- the icon: open/closed folder, or the file type's own glyph ---
    let (icon, icon_color) = if e.is_dir {
        let open = tree.is_expanded(&e.path);
        let glyph = match (nerd, open) {
            (true, true) => glyphs.folder_open.as_str(),
            (true, false) => glyphs.folder.as_str(),
            (false, true) => "▾",
            (false, false) => "▸",
        };
        (glyph.to_string(), theme.link)
    } else if nerd {
        let (glyph, kind) = crate::tree::file_icon(&e.name);
        (glyph.to_string(), icon_color(theme, kind))
    } else {
        // Without a Nerd Font a file gets no glyph, but still needs the column
        // the sibling directories' arrows take, or the names zigzag.
        (" ".to_string(), theme.text_dim)
    };

    let mut name_style = Style::default().fg(if e.is_dir { theme.link } else { theme.text }.to_ratatui());
    if e.is_dir {
        name_style = name_style.add_modifier(Modifier::BOLD);
    }

    // --- assemble, truncating the NAME (never the guides) to fit ---
    let fixed = prefix.chars().count() + icon.chars().count() + 1;
    let room = width.saturating_sub(fixed);
    let name: std::borrow::Cow<str> = if e.name.chars().count() > room {
        e.name.chars().take(room).collect::<String>().into()
    } else {
        e.name.as_str().into()
    };
    let pad = width.saturating_sub(fixed + name.chars().count());

    let mut spans = vec![
        Span::styled(
            prefix,
            sel_bg(Style::default().fg(theme.text_dim.to_ratatui()).add_modifier(Modifier::DIM)),
        ),
        Span::styled(icon, sel_bg(Style::default().fg(icon_color.to_ratatui()))),
        Span::styled(" ", sel_bg(Style::default())),
    ];
    spans.extend(screen_spans(&name, sel_bg(name_style)));
    spans.push(Span::styled(" ".repeat(pad), sel_bg(Style::default())));
    Line::from(spans)
}

/// Draw the `:diff` conflict view: the buffer on the left, the file on the
/// right, aligned row for row.
///
/// The alignment is already computed (`diff::align`), so this only has to place
/// it: one screen row per `diff::Row`, a filler bar where a side has no line,
/// and the whole line coloured the way `git diff` colours it. Both columns read
/// the SAME scroll offset, which is what makes them stay in step without any
/// notion of bound scrolling.
fn render_diff(frame: &mut Frame, app: &App, view: &crate::diff::DiffView, area: Rect) {
    use crate::diff::Row;

    let theme = &app.theme;
    let accent = theme.link.to_ratatui();
    let dim = theme.text_dim.to_ratatui();
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(accent))
        .style(Style::default().bg(theme.background.to_ratatui()))
        .title(Span::styled(
            format!(" diff: {} ", view.name),
            Style::default().fg(accent).add_modifier(Modifier::BOLD),
        ))
        .title_bottom(
            Line::from(Span::styled(
                " Tab cycle · n p difference · l f b all · w commit · q abort ",
                Style::default().fg(dim),
            ))
            .right_aligned(),
        );
    let inner = block.inner(area);
    frame.render_widget(Clear, area);
    frame.render_widget(block, area);
    if inner.width < 8 || inner.height < 3 {
        return;
    }

    // A header row naming the sides, then the rows themselves, then a row for
    // messages. The divider takes one cell, so the two halves split what is
    // left.
    let side = (inner.width as usize - 1) / 2;
    let right_w = inner.width as usize - 1 - side;
    let head = Rect { height: 1, ..inner };
    let body = Rect {
        y: inner.y + 1,
        height: (crate::diff::DiffView::body_height(area.height) as u16).min(inner.height - 2),
        ..inner
    };

    // The view covers the status line, so its messages — a refused `w` above
    // all, which leaves the view open — take this row instead. Reserved even
    // when empty (`DiffView::body_height`): nothing scrolls under it, and the
    // body does not jump a row when a message comes and goes.
    let message = app.flash.as_ref().and_then(|f| Some((f.text.as_ref()?, &f.kind)));
    if let Some((text, kind)) = message {
        let style = match kind {
            FlashKind::Error => Style::default().fg(theme.error.to_ratatui()),
            FlashKind::Info => Style::default().fg(dim),
        };
        let row = Rect { y: body.y + body.height, height: 1, ..inner };
        let text = elide(&format!(" {text}"), inner.width as usize);
        frame.render_widget(Paragraph::new(Line::from(Span::styled(text, style))), row);
    }

    let pad = |s: String, w: usize| -> String {
        let mut out = elide(&s, w);
        let used = display_width(&out) as usize;
        out.push_str(&" ".repeat(w.saturating_sub(used)));
        out
    };
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(pad(" live — in the editor".into(), side), Style::default().fg(dim)),
            Span::styled("│", Style::default().fg(dim)),
            Span::styled(pad(" file — on disk".into(), right_w), Style::default().fg(dim)),
        ])),
        head,
    );

    // The filler bar: a row where this side has no line at all. Drawn rather
    // than left blank, so a reader can tell "nothing here" from "an empty line
    // here" — which in Markdown is a meaningful difference.
    let filler = |w: usize| "\u{2504}".repeat(w);
    // A tab in either side is drawn as the editor draws it.
    let tab = app.config.editor.tab_width;
    let current = view.align.hunks.get(view.hunk).cloned();

    let mut lines: Vec<Line> = Vec::with_capacity(body.height as usize);
    for i in 0..body.height as usize {
        let row_index = view.scroll + i;
        let Some(row) = view.align.rows.get(row_index) else {
            break;
        };
        let (colour, marks) = match row {
            Row::Same { .. } => (theme.text.to_ratatui(), (' ', ' ')),
            Row::Changed { .. } => (theme.diff_change.to_ratatui(), ('~', '~')),
            Row::Added { .. } => (theme.diff_add.to_ratatui(), (' ', '+')),
            Row::Removed { .. } => (theme.diff_remove.to_ratatui(), ('-', ' ')),
        };
        // The divider carries BOTH facts at once: its glyph points at the side
        // this difference keeps, and its colour says whether this is the
        // difference `n` / `p` last landed on. Two columns of chrome for that
        // would cost more width than the text can spare.
        let here = current.as_ref().is_some_and(|h| h.contains(&row_index));
        let chosen = view.side_at(row_index);
        let bar = match chosen {
            Some(s) => Span::styled(
                s.glyph().to_string(),
                match here {
                    true => Style::default().fg(accent).add_modifier(Modifier::BOLD),
                    false => Style::default().fg(dim),
                },
            ),
            None => Span::styled("│".to_string(), Style::default().fg(dim)),
        };

        // A side that loses the merge is DIMMED, so the surviving document can
        // be read straight down the screen. `Both` dims neither, which is why
        // "both kept" needs no visual vocabulary of its own.
        let keeps = |mine: bool| match chosen {
            None => true,
            Some(crate::diff::Side::Both) => true,
            Some(crate::diff::Side::Live) => mine,
            Some(crate::diff::Side::File) => !mine,
        };
        let text = |line: Option<usize>,
                    from: &[String],
                    mark: char,
                    w: usize,
                    live: bool|
         -> Vec<Span<'static>> {
            match line {
                Some(n) => screen_spans(
                    &pad(format!("{mark}{}", expand_tabs(from.get(n).map_or("", |l| l), 0, tab)), w),
                    match keeps(live) {
                        true => Style::default().fg(colour),
                        false => Style::default().fg(dim).add_modifier(Modifier::CROSSED_OUT),
                    },
                ),
                None => vec![Span::styled(filler(w), Style::default().fg(dim))],
            }
        };
        let mut cells = text(row.left(), &view.mine, marks.0, side, true);
        cells.push(bar);
        cells.extend(text(row.right(), &view.theirs, marks.1, right_w, false));
        lines.push(Line::from(cells));
    }
    frame.render_widget(Paragraph::new(lines), body);
}

/// Draw the `:help` overlay: a rounded box over the page, the categories as
/// tabs along its top — the current one underlined in the accent — and the
/// current category's rows below, scrolled. Keys, descriptions and prose each
/// take a colour the theme already has, so help looks like the rest of Shoin.
fn render_help(frame: &mut Frame, app: &App, help: &Help, area: Rect) {
    let theme = &app.theme;
    let margin = 2u16;
    let rect = Rect {
        x: area.x + margin,
        y: area.y + margin.min(area.height / 4),
        width: area.width.saturating_sub(margin * 2).max(10),
        height: area.height.saturating_sub(margin * 2).max(3),
    };

    let accent = theme.link.to_ratatui();
    let dim = theme.text_dim.to_ratatui();
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(accent))
        .style(Style::default().bg(theme.background.to_ratatui()))
        .title(Span::styled(" help ", Style::default().fg(accent).add_modifier(Modifier::BOLD)))
        .title_bottom({
            // The `/` being typed, else what the last key had to say, else
            // the keys.
            let (text, color) = match (&help.typing, &help.status) {
                (Some(q), _) => (format!(" /{q}\u{2502} "), theme.text.to_ratatui()),
                (None, Some(msg)) => (format!(" {msg} "), theme.text.to_ratatui()),
                (None, None) => (" Tab category · / search · n/N next · q close ".to_string(), dim),
            };
            Line::from(Span::styled(text, Style::default().fg(color))).right_aligned()
        });
    let inner = block.inner(rect);
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    if inner.height < 4 || inner.width < 4 {
        return;
    }

    // The tabs, and the accent line under the current one.
    let mut tabs = vec![Span::raw(" ")];
    let mut under = vec![Span::raw(" ")];
    for (i, cat) in help.cats.iter().enumerate() {
        let label = format!(" {} ", cat.name);
        let w = label.chars().count();
        if i == help.cat {
            tabs.push(Span::styled(label, Style::default().fg(accent).add_modifier(Modifier::BOLD)));
            under.push(Span::styled("\u{2501}".repeat(w), Style::default().fg(accent)));
        } else {
            tabs.push(Span::styled(label, Style::default().fg(dim)));
            under.push(Span::raw(" ".repeat(w)));
        }
        tabs.push(Span::raw(" "));
        under.push(Span::raw(" "));
    }
    let row = |dy: u16, h: u16| Rect { x: inner.x, y: inner.y + dy, width: inner.width, height: h };
    frame.render_widget(Paragraph::new(Line::from(tabs)), row(0, 1));
    frame.render_widget(Paragraph::new(Line::from(under)), row(1, 1));

    let body = Rect { x: inner.x + 1, width: inner.width - 1, ..row(3, inner.height - 3) };
    let rows = help.rows();
    let max_scroll = rows.len().saturating_sub(body.height as usize);
    let scroll = help.scroll.min(max_scroll) as u16;
    let lines: Vec<Line> =
        rows.iter().enumerate().map(|(i, r)| help_row(app, r, help.mark == Some(i))).collect();
    frame.render_widget(Paragraph::new(lines).scroll((scroll, 0)), body);
}

/// One help row in the theme's colours: headings in the accent, keys in the
/// code colour, descriptions in the text colour with their `·` separators
/// dimmed, prose and notes dimmed.
fn help_row(app: &App, row: &crate::help::Row, marked: bool) -> Line<'static> {
    use crate::help::Row;
    let theme = &app.theme;
    let fg = |c: ThemeColor| Style::default().fg(c.to_ratatui());
    let mut line = match row {
        Row::Title(t, note) => {
            let mut spans = vec![Span::styled(t.clone(), fg(theme.link).add_modifier(Modifier::BOLD))];
            if !note.is_empty() {
                spans.push(Span::styled(format!("   {note}"), fg(theme.text_dim)));
            }
            Line::from(spans)
        }
        Row::Entry { keys, desc, width } => {
            let mut spans = vec![
                Span::raw("  "),
                Span::styled(format!("{keys:<width$}"), fg(theme.code)),
                Span::raw("  "),
            ];
            for (i, part) in desc.split(" · ").enumerate() {
                if i > 0 {
                    spans.push(Span::styled(" · ", fg(theme.text_dim)));
                }
                spans.push(Span::styled(part.to_string(), fg(theme.text)));
            }
            Line::from(spans)
        }
        Row::Text(t) => Line::from(Span::styled(format!("  {t}"), fg(theme.text_dim))),
        Row::Blank => Line::default(),
    };
    if marked {
        line = line.style(theme.selected(Style::default()));
        // The spans' own colours go too when the selection has its own.
        for span in &mut line.spans {
            span.style = theme.selected(span.style);
        }
    }
    line
}

/// The first and last buffer lines visible IN THE FOCUSED PANE, recomputing the
/// same geometry the renderer uses. Drives the `H`/`M`/`L` screen motions.
pub fn visible_line_range(app: &App, area: Rect) -> Option<(usize, usize)> {
    let cfg = &app.config;
    let rect = focused_rect(app, area)?;
    let lay = Layout::compute(&cfg.layout, rect.width, rect.height, 0);

    let mut cache = app.cache.borrow_mut();
    cache.sync(app, lay.measure);

    let top = focused_top(app, &cache, &lay);
    let first = cache.row(top)?.line();
    let last_row = (top + lay.height as usize)
        .min(cache.total_rows())
        .saturating_sub(1);
    let last = cache.row(last_row)?.line();
    Some((first, last))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ScrollUnit {
    Row,
    Line,
}

/// Move the focused pane by lines for Ctrl-e/y or rows for the wheel.
/// The cursor stays where it is
/// unless the new view would leave it outside `scroll_off`, and then it moves
/// just far enough, onto the nearest row of text — vim's rule, which is what
/// lets the page move under a cursor that is not meant to.
///
/// The rows are this frame's. Moving the cursor can draw the lines it
/// leaves and the ones it reaches another way (a line's markers shown, a
/// display block's source instead of its layout), so the new top comes
/// with where it is in the text, for [`settled_view`] to find it again in
/// the rows the next frame draws.
pub fn scrolled_view(app: &App, area: Rect, delta: isize, unit: ScrollUnit) -> Option<(ScrollTop, Cursor, Option<ReadingTop>, ViewTop)> {
    let cfg = &app.config;
    let rect = focused_rect(app, area)?;
    let lay = Layout::compute(&cfg.layout, rect.width, rect.height, 0);

    let mut cache = app.cache.borrow_mut();
    cache.sync(app, lay.measure);

    let cursor = app.buffer.cursor;
    let total = cache.total_rows();
    if total == 0 {
        return None;
    }
    let cursor_row = shown_cursor_row(app, &cache, cursor);
    let top = pane_top(app, &cache, &lay, app,
        cursor.line, cursor_row, focused_scroll(app)).row;
    let window = Window::of(app, &cache, &lay);
    if delta > 0 && (top >= window.last_top || last_reachable(app, &cache, app.buffer.last_line()) < window.height) {
        return None;
    }
    let new_top = match unit {
        ScrollUnit::Row => top.saturating_add_signed(delta),
        ScrollUnit::Line => {
            let lines = window.units(app, &cache);
            if delta > 0 {
                let last = lines.of(window.last_top).start;
                if top >= last {
                    return None;
                }
                lines.advance(top, delta as usize).min(last)
            } else {
                lines.retreat(lines.of(top).start, delta.unsigned_abs())
            }
        }
    }.min(window.last_top);
    let mut at = view_top(app, &cache, new_top)?;
    let (cursor, kept) = carried_cursor(app, &cache, &window, new_top, cursor_row, unit)?;
    if delta > 0 && cursor.line > app.buffer.cursor.line
        && cache.is_concealed(cursor.line)
        && cache.embed(cursor.line).is_some_and(|embed| embed.len() > window.height)
    {
        at.entering_embed = Some((top, cursor.line));
    }
    Some((window.scroll(new_top, cursor), cursor, kept, at))
}

/// The view [`scrolled_view`] asked for, in the rows as they are now: its
/// top found again by its place in the text, and the cursor carried inside
/// it once more if the lines it moved between are drawn another way now.
/// `None` when the top's place is gone (no text).
pub fn settled_view(app: &App, area: Rect, at: &ViewTop, unit: ScrollUnit) -> Option<(ScrollTop, Cursor, Option<ReadingTop>)> {
    let cfg = &app.config;
    let rect = focused_rect(app, area)?;
    let lay = Layout::compute(&cfg.layout, rect.width, rect.height, 0);

    let mut cache = app.cache.borrow_mut();
    cache.sync(app, lay.measure);

    let total = cache.total_rows();
    if total == 0 {
        return None;
    }
    let window = Window::of(app, &cache, &lay);
    let top = view_top_row(&cache, at).min(window.last_top);
    let cursor = app.buffer.cursor;
    let cursor_row = shown_cursor_row(app, &cache, cursor);
    let (carried, kept) = carried_cursor(app, &cache, &window, top, cursor_row, unit)?;
    if let Some((previous_top, line)) = at.entering_embed {
        let source_top = cursor_row.saturating_sub(window.pad);
        // Revealing the embed can leave its cursor above the requested
        // window. Carrying it past the embed would expand it again and
        // send the view past the preview. Keep the nearest top that shows
        // the source if it still advances the view. A later notch can
        // continue past the source, since the preview is already closed.
        if cursor.line == line && carried.line > line && !cache.is_concealed(line)
            && previous_top < source_top && source_top < top
            && !crate::render::conceal::ActiveSet::compute(&app.mode, &carried, app.anchor).contains(line)
        {
            return Some((window.scroll(source_top, cursor), cursor, kept));
        }
    }
    Some((window.scroll(top, carried), carried, kept))
}

/// The top the next frame draws with the cursor where it is, from a view
/// that starts at `top`: `top` itself while the cursor is inside it, else
/// moved just far enough to show it, as the frame would.
pub fn view_showing_cursor(app: &App, area: Rect, top: ScrollTop) -> Option<ScrollTop> {
    let cfg = &app.config;
    let rect = focused_rect(app, area)?;
    let lay = Layout::compute(&cfg.layout, rect.width, rect.height, 0);

    let mut cache = app.cache.borrow_mut();
    cache.sync(app, lay.measure);

    let cursor_row = shown_cursor_row(app, &cache, app.buffer.cursor);
    Some(pane_top(app, &cache, &lay, app, app.buffer.cursor.line, cursor_row, top))
}

/// The row the focused pane shows the cursor on, in the rows the last sync
/// left: for tests that check where a scroll left it.
#[cfg(test)]
pub(crate) fn shown_row(app: &App) -> usize {
    shown_cursor_row(app, &app.cache.borrow(), app.buffer.cursor)
}

/// The row the focused pane shows the cursor on: its own, or in Normal
/// mode the drawn block's row it was kept on ([`view_row`]).
fn shown_cursor_row(app: &App, cache: &RenderCache, cursor: Cursor) -> usize {
    let (row, _) = cache.locate(cursor.line, cursor.col);
    view_row(app, cache, cursor, row, app.reading_top(app.focus_pane))
}

fn focused_scroll(app: &App) -> ScrollTop {
    app.layout.pane(app.focus_pane).map(|p| p.scroll.top.get()).unwrap_or_default()
}

fn focused_top(app: &App, cache: &RenderCache, lay: &Layout) -> usize {
    let row = shown_cursor_row(app, cache, app.buffer.cursor);
    pane_top(app, cache, lay, app, app.buffer.cursor.line, row, focused_scroll(app)).row
}

fn scroll_context(doc: &crate::app::BufferState, cache: &RenderCache, lay: &Layout, line: usize) -> EofScroll {
    EofScroll {
        explicit: true,
        line,
        doc: doc.id,
        revision: doc.buffer.revision,
        rows: cache.total_rows(),
        measure: lay.measure,
        height: lay.height,
    }
}

fn remember_top(app: &App, cache: &RenderCache, pane: &crate::render::pane::Pane, scroll: ScrollTop, row: usize, height: u16) {
    let top = scroll.row;
    pane.scroll.top.set(scroll);
    // And where it is in the text, for the next frame to find it again.
    let anchor = (!app.view).then(|| anchor_at(cache, top)).flatten();
    match anchor {
        Some(at) => {
            let span = cache.line_span(at.cursor.line);
            app.scroll_anchors.borrow_mut().insert(pane.id, ScrollAnchor {
                row: top, doc: pane.doc, at, span, screen_row: row.saturating_sub(top), height,
            })
        }
        None => app.scroll_anchors.borrow_mut().remove(&pane.id),
    };
}

/// Settle the view in the rows this input will draw, even when
/// another key arrives before the next frame.
pub(crate) fn settle_view(app: &App, area: Rect) {
    let Some(rect) = focused_rect(app, area) else { return };
    let Some(pane) = app.layout.pane(app.focus_pane) else { return };
    let lay = Layout::compute(&app.config.layout, rect.width, rect.height, 0);
    let mut cache = app.cache.borrow_mut();
    cache.sync(app, lay.measure);
    let cursor = app.buffer.cursor;
    let row = shown_cursor_row(app, &cache, cursor);
    let previous = anchored_top(app, &cache, pane);
    let top = pane_top(app, &cache, &lay, app, cursor.line, row, previous);
    remember_top(app, &cache, pane, top, row, lay.height);
}

/// Intermediate cursor positions in a run of ordinary motions. Skipping
/// them entirely would turn repeated j into a jump and lose reversals.
pub(crate) struct Landing {
    cursor: Cursor,
    active: crate::render::conceal::ActiveSet,
    drawn: bool,
    kept: Option<ReadingTop>,
}

impl Landing {
    pub(crate) fn of(app: &App) -> Self {
        Self {
            cursor: app.buffer.cursor, active: app.active.clone(),
            drawn: app.cursor_line_rendered(), kept: app.reading_top(app.focus_pane),
        }
    }
}

/// Apply the path against one shared row index. Only reveals that can
/// change the rows need their own index. Leave the final landing to
/// settle_view or the frame, which will sync with the real active set.
pub(crate) fn settle_path(app: &mut App, area: Rect, path: &mut Vec<Landing>) {
    use crate::render::conceal::ActiveSet;
    if path.is_empty() { return; }
    let Some(rect) = focused_rect(app, area) else { path.clear(); return };
    let lay = Layout::compute(&app.config.layout, rect.width, rect.height, 0);
    let saved = std::mem::replace(&mut app.active, ActiveSet::none());
    let mut cache = app.docs[app.current()].cache.borrow_mut();
    cache.sync(app, lay.measure);
    for Landing { cursor, active, drawn, kept } in path.drain(..) {
        let line = cursor.line;
        // Short inline markup can change columns without moving any
        // row. Check the revealed width and the rendered row count.
        let plain = active.start == line && active.end == line
            && cache.entry(line).is_some_and(|e| {
                let (first, last) = cache.line_rows(line);
                e.embed.is_none() && (e.cmap.ops.is_empty()
                    || (cache.is_concealed(line) && first == last && e.leading_shift >= 0
                        && e.source.len() <= usize::from(lay.measure)
                        && text_width(&e.source, app.config.editor.tab_width) <= lay.measure))
            })
            && crate::render::hidden::math_block_at(&app.blocks, line).is_none()
            && crate::render::hidden::mermaid_block_at(&app.blocks, line).is_none();
        let active = if plain { ActiveSet::none() } else { active };
        if app.active != active {
            app.active = active;
            cache.sync(app, lay.measure);
        }
        let Some(pane) = app.layout.pane(app.focus_pane) else { break };
        let row = cache.locate(line, cursor.col).0;
        let row = if drawn { drawn_cursor_row(&cache, cursor, row, kept) } else { row };
        let previous = anchored_top(app, &cache, pane);
        let top = pane_top(app, &cache, &lay, app, line, row, previous);
        remember_top(app, &cache, pane, top, row, lay.height);
    }
    app.active = saved;
}

/// A wrap is indivisible when choosing the top (Neovim without smoothscroll).
/// Drawn rows have their own j/k positions. Spacers and lines taller than the
/// pane also have to be traversable a row at a time.
struct Placement<'a> {
    cache: &'a RenderCache,
    height: usize,
    end: usize,
    pad: usize,
}

impl Placement<'_> {
    fn whole_line(&self, row: usize) -> Range<usize> {
        if let Some(r) = self.cache.row(row).filter(|r| !r.is_spacer() && r.embedded().is_none()) {
            let (first, last) = self.cache.line_rows(r.line());
            return first..last + 1;
        }
        row..row + 1
    }

    fn span(&self, row: usize) -> Range<usize> {
        let line = self.whole_line(row);
        if line.len() > self.height { row..row + 1 } else { line }
    }

    /// scroll_cursor_halfway takes one whole line on each side per
    /// round. Only scroll_cursor_bot starts the pair above the cursor.
    fn halfway(&self, cursor: Range<usize>, prefer_above: bool) -> usize {
        self.halfway_lines(cursor, prefer_above, false)
    }

    fn halfway_lines(&self, cursor: Range<usize>, prefer_above: bool, count_empty: bool) -> usize {
        let (mut top, mut bottom) = (cursor.start, cursor.end);
        while top > 0 && bottom - top < self.height {
            for above in [prefer_above, !prefer_above] {
                if above {
                    let next = self.whole_line(top - 1).start;
                    if bottom - next > self.height {
                        return top;
                    }
                    top = next;
                } else if bottom < self.end {
                    bottom = self.whole_line(bottom).end;
                } else if count_empty {
                    // zz counts a blank row below EOF on each round.
                    bottom += 1;
                }
            }
        }
        top
    }

    /// scroll_cursor_top walks whole lines above the cursor. For each
    /// that fits within scrolloff, budget a line below as well. A wrap
    /// can exhaust the pane before both sides fit.
    fn context_top(&self, cursor: Range<usize>) -> usize {
        let (mut top, mut bottom) = (cursor.start, cursor.end);
        while top > 0 && cursor.start - top < self.pad {
            top = self.whole_line(top - 1).start;
            if cursor.start - top <= self.pad && bottom < self.end {
                // Neovim excludes the final logical line, even if it wraps.
                let next = self.whole_line(bottom).end;
                if next < self.end {
                    bottom = next;
                }
            }
            if bottom - top > self.height {
                return self.halfway(cursor, false);
            }
        }
        top
    }

    fn place(&self, old: usize, row: usize) -> usize {
        let line = self.whole_line(row);
        // Within a line taller than the pane Neovim adjusts skipcol
        // in screen rows. Neither margin can extend past that line.
        if line.len() > self.height {
            let pad = self.pad.min((self.height - 1) / 2);
            let lower = (row + 1 + pad).saturating_sub(self.height);
            return old.clamp(lower, row.saturating_sub(pad))
                .clamp(line.start, line.end - self.height);
        }
        let cursor = line;
        let upper = cursor.start.saturating_sub(self.pad);
        let lower = (cursor.end + self.pad).min(self.end).saturating_sub(self.height);
        if old <= upper && old >= lower {
            return old;
        }

        // A new top must start a whole line. Round the two limits
        // inward so a wrap cannot push us across the opposite margin.
        let first = if lower == 0 { 0 } else { self.span(lower - 1).end };
        // Refilling at EOF can show the tail of an oversized line.
        let last = if cursor.end + self.pad >= self.end {
            self.span(upper).start
        } else {
            self.whole_line(upper).start
        };
        if first <= last {
            // Paired context can overflow even when the row margins
            // fit. Keep the halfway result on subsequent redraws too.
            let top = self.move_top(old, cursor.clone());
            if old > upper || (top > upper && cursor.end + self.pad < self.end) {
                let context = self.context_top(cursor.clone());
                if context > upper {
                    return context;
                }
            }
            // A whole line can leave unused rows at the bottom. Keep
            // scroll_cursor_bot's halfway landing across redraws.
            if old < lower && (top < first || old + self.height >= cursor.end) {
                let alternate = self.halfway(cursor, true);
                if alternate < first && (top == alternate || old == alternate) {
                    return alternate;
                }
            }
            return top.clamp(first, last);
        }

        // No whole-line top can satisfy both margins. Keep a direct
        // halfway landing. The bottom routine's opposite tie break is
        // stable only when it leaves enough context above the cursor.
        let center = self.halfway(cursor.clone(), false);
        if old != center && old < lower {
            let alternate = self.halfway(cursor.clone(), true);
            if alternate <= last && self.move_top(old, cursor.clone()) == alternate
                && self.move_top(alternate, cursor) == alternate {
                return alternate;
            }
        }
        center
    }

    /// update_topline compares line numbers plus scrolloff. Walk only
    /// as far as the threshold, regardless of the jump distance.
    fn distant_up(&self, old: usize, cursor: usize) -> bool {
        let threshold = (self.height / 2).saturating_sub(1).max(2);
        // An edit can leave the old top past EOF. There are no
        // surviving line boundaries to traverse in the deleted text.
        if old >= self.end {
            return old + self.pad >= cursor + threshold;
        }
        let lines = self.lines();
        if self.pad >= threshold {
            old >= cursor || lines.advance(old, self.pad - threshold) >= cursor
        } else {
            lines.advance(cursor, threshold - self.pad) <= old
        }
    }

    fn lines(&self) -> Units<'_> {
        Units { cache: self.cache, height: self.height, end: self.end, whole: true }
    }

    fn move_top(&self, old: usize, cursor: Range<usize>) -> usize {
        if old + self.pad > cursor.start && old > 0 {
            return if self.distant_up(old, cursor.start) {
                self.halfway(cursor, false)
            } else {
                self.context_top(cursor)
            };
        }

        self.scroll_bottom(old, cursor)
    }

    fn scroll_bottom(&self, old: usize, cursor: Range<usize>) -> usize {
        let bottom = old + self.height;
        if bottom >= self.end {
            return old;
        }
        // Rows occupied by a partial line are empty for scrolloff.
        // They still offset the distance to scroll (target - bottom).
        let botline = self.whole_line(bottom).start;
        if cursor.end + self.pad <= botline {
            return old;
        }
        // update_topline goes straight to halfway for distant jumps.
        // Closer ones go through scroll_cursor_bot, which walks out from
        // the cursor in pairs until it covers both the gap to the first
        // incomplete line and the requested context below.
        // This threshold counts lines, even though the fit below counts
        // screen rows. Only walk the gap when the row estimate exceeds it.
        if cursor.start + self.pad > botline + self.height {
            let lines = self.lines();
            let distant = if self.pad > self.height {
                cursor.start >= botline || lines.advance(cursor.start, self.pad - self.height) > botline
            } else {
                lines.advance(botline, self.height - self.pad) < cursor.start
            };
            if distant {
                return self.halfway(cursor, false);
            }
        }
        let (mut above, mut below) = (cursor.start, cursor.end);
        let mut target = below;
        while above > 0 && (above > botline || below < (cursor.end + self.pad).min(self.end)) {
            above = self.whole_line(above - 1).start;
            if below < self.end {
                below = self.whole_line(below).end;
            }
            if below - above > self.height {
                // An overflowing pair doesn't contribute to the scroll
                // distance. Keep the packed view if nothing must move.
                return if target <= bottom { old } else { self.halfway(cursor, true) };
            }
            if target < cursor.end + self.pad {
                target = below;
            }
        }
        let mut top = old;
        let mut lines = 0;
        while top + self.height < target {
            top = self.whole_line(top).end;
            lines += 1;
        }
        if lines >= self.height && lines > 1 {
            self.halfway(cursor, true)
        } else {
            top
        }
    }
}

fn pane_top(app: &App, cache: &RenderCache, lay: &Layout, doc: &crate::app::BufferState, line: usize, row: usize, previous: ScrollTop) -> ScrollTop {
    let last_line = doc.buffer.last_line();
    let top = scroll_offset(row, scroll_end(app, last_line, cache), lay, &app.config.layout,
        app.config.editor.scroll_off, previous.row, app.view);
    if app.view || app.config.layout.typewriter {
        return ScrollTop { row: top, eof: None };
    }
    let context = scroll_context(doc, cache, lay, line);
    // Explicit placement may leave less than scrolloff below a fully
    // visible line. Within an oversized line keep tracking the cursor row.
    if previous.eof == Some(context) && previous.row <= row
        && (top <= previous.row || cache.line_rows(line).1 < previous.row + usize::from(lay.height)) {
        return previous;
    }

    let height = usize::from(lay.height).max(1);
    let pad = usize::from(app.config.editor.scroll_off).min((height - 1) / 2);
    let end = (cache.line_rows(last_line).1 + 1).max(row + 1);
    let full = end.saturating_sub(height);
    let placement = Placement { cache, height, end, pad: usize::from(app.config.editor.scroll_off) };
    let borrowed = previous.eof.is_some_and(|e| e.doc == doc.id) && previous.row > full;
    let top = if borrowed {
        // Preserve the wheel's partial top until the cursor needs
        // more context. Then align a new top to the start of its line.
        let refill = Placement { pad, ..placement };
        if refill.distant_up(previous.row, row) {
            row.saturating_sub((height - 1) / 2).min(full)
        } else if top < previous.row {
            placement.span(top).start
        } else {
            previous.row
        }
    } else {
        // A shorter buffer alone does not move the view. Scroll only
        // when the cursor needs context, even after deleting at EOF.
        placement.place(previous.row, row)
    };
    let eof = (borrowed && top > full).then_some(EofScroll { explicit: false, ..context });
    ScrollTop { row: top, eof }
}

fn last_reachable(app: &App, cache: &RenderCache, last_line: usize) -> usize {
    if app.mode.allows_past_end() {
        cache.total_rows() - 1
    } else {
        cache.line_rows(last_line).1
    }
}

/// A wrapped final line starts at its first row. If it cannot fit in
/// the pane, keep its continuation rows reachable. Drawn blocks scroll
/// one row at a time even when the whole block would fit.
pub(crate) fn scroll_limit(app: &App, cache: &RenderCache, last_line: usize, height: usize) -> usize {
    let (first, last) = cache.line_rows(last_line);
    let reachable = last_reachable(app, cache, last_line);
    if reachable > last {
        return reachable;
    }
    if last - first >= height || (first != last && drawn_row(cache, last).is_some()) {
        last
    } else {
        first
    }
}

/// The rows of a pane a scrolled view's cursor must stay in.
struct Window {
    height: usize,
    /// `scroll_off`, as far as the pane's height allows it.
    pad: usize,
    /// The last row the view can start at.
    last_top: usize,
    context: EofScroll,
    total: usize,
}

impl Window {
    fn units<'a>(&self, app: &App, cache: &'a RenderCache) -> Units<'a> {
        Units { cache, height: self.height, end: last_reachable(app, cache, app.buffer.last_line()) + 1, whole: true }
    }

    fn scroll(&self, row: usize, cursor: Cursor) -> ScrollTop {
        let eof = Some(EofScroll {
            line: cursor.line, ..self.context
        });
        ScrollTop { row, eof }
    }

    fn of(app: &App, cache: &RenderCache, lay: &Layout) -> Window {
        let total = cache.total_rows();
        let height = (lay.height as usize).max(1);
        let pad = (app.config.editor.scroll_off as usize).min(height.saturating_sub(1) / 2);
        let last_top = scroll_limit(app, cache, app.buffer.last_line(), height);
        let context = scroll_context(app, cache, lay, app.buffer.cursor.line);
        Window { height, pad, last_top, total, context }
    }
}

/// The cursor for a view starting at `top`: where it is when its row,
/// `cursor_row`, is inside the window, else on the nearest row of text in
/// it.
///
/// With it comes the drawn row to keep the cursor on ([`ReadingTop`]): in
/// Normal mode, a cursor carried onto a drawn block's row stays on that
/// row, as `j` and `k` leave it, and one left where it was keeps its own.
fn carried_cursor(
    app: &App, cache: &RenderCache, window: &Window, top: usize, cursor_row: usize, unit: ScrollUnit,
) -> Option<(Cursor, Option<ReadingTop>)> {
    let cursor = app.buffer.cursor;
    let Window { height, pad, total, .. } = *window;
    if unit == ScrollUnit::Line {
        // Correct whole lines before resolving the goal column. The bottom
        // margin disappears when the final line fits (cursor_correct).
        let lines = window.units(app, cache);
        let current = lines.of(cursor_row).start;
        let target = lines.cursor_correct(top, current, usize::from(app.config.editor.scroll_off));
        if target == current && (top..top + height).contains(&cursor_row) {
            return Some((cursor, app.reading_top(app.focus_pane)));
        }
        return cursor_on_row(app, cache, target, top + height - 1);
    }
    let lo = if top == 0 { 0 } else { (top + pad).min(window.last_top) };
    let hi = (top + height - 1).saturating_sub(pad).min(total - 1).max(lo);
    let down = cursor_row < lo;
    let mut row = match cursor_row {
        r if r < lo => lo,
        r if r > hi => hi,
        _ => return Some((cursor, app.reading_top(app.focus_pane))),
    };
    // Line spacing's air has no text to stand on: step past it, away from
    // the edge the cursor was pushed off.
    while cache.row(row).is_some_and(|r| r.is_spacer()) {
        match down {
            true if row < hi => row += 1,
            false if row > lo => row -= 1,
            _ => break,
        }
    }
    cursor_on_row(app, cache, row, hi)
}

/// The cursor put on `row`: kept on it when it is a drawn block's row the
/// cursor line shows drawn, at the goal on a line's first row, and at the
/// start of a later row of a wrapped line. `hi` is the last row shown: a
/// goal past it on the same line stops at the end of that row.
fn cursor_on_row(app: &App, cache: &RenderCache, row: usize, hi: usize) -> Option<(Cursor, Option<ReadingTop>)> {
    let cfg = &app.config;
    let cursor = app.buffer.cursor;
    let tw = cfg.editor.tab_width;
    if !app.view && app.cursor_line_rendered() {
        if let Some(top) = drawn_top(cache, row, tw) {
            return Some((top.cursor, Some(top)));
        }
    }
    let target = cache.row(row)?;
    let line = target.line();
    let len = app.buffer.line_len(line);
    let to_source = |col| {
        if cache.is_concealed(line) { source_col(cache, line, col, tw) } else { col }
    };
    // The first row of a line keeps the column, as `j` does; a later row of a
    // wrapped one starts where that row does.
    let first = cache.locate(line, 0).0 == row;
    if first {
        // Onto the goal, which it keeps, as `j` does and Neovim's scroll:
        // after `$`, the end of the line it is carried to.
        // Insert's caret stands before a tab, so a goal not yet measured
        // is the tab's first cell there, as Insert's Up and Down have it.
        let cells = match cursor.goal_cells {
            None if app.mode.allows_past_end() => crate::text::motion::goal_start_cells(&app.buffer, cursor, tw),
            _ => crate::text::motion::goal_cells(&app.buffer, cursor, tw),
        };
        let mut col = crate::text::motion::col_at_cells(&app.buffer, line, cells, tw);
        // The goal stays, but the cursor stays on the rows the scroll shows:
        // a goal on a row of the line past them (`$` on a paragraph taller
        // than the pane, or the cursor's own line carried up to its first
        // row) takes the last column of the last row shown, or the renderer
        // would scroll on to the cursor.
        let next = cache.row(hi + 1).filter(|r| r.line() == line && r.editable && !r.is_spacer());
        if let Some(next) = next {
            col = col.min(to_source(next.start_col).saturating_sub(1));
        }
        return Some((Cursor { line, col, goal_col: cursor.goal_col, goal_cells: Some(cells) }, None));
    }
    let col = to_source(target.start_col);
    Some((Cursor::new(line, col.min(len)), None))
}

/// Where a scrolled view's top is in the text ([`scrolled_view`]).
#[derive(Clone, Copy, Debug)]
pub struct ViewTop {
    /// The row's line.
    line: usize,
    /// The lines whose rows it is counted in: the display block it is in,
    /// whose source and layout take different rows, or else its line and
    /// any it stands for (a closed fold's).
    first: usize,
    last: usize,
    /// Which of those lines' rows it is, and how many they took.
    within: usize,
    rows: usize,
    /// Whether its line was drawn with its markers hidden.
    concealed: bool,
    /// For a row of the line's text, the drawn column it starts at.
    col: Option<usize>,
    /// The previous top and the tall embed the cursor is carried down onto.
    entering_embed: Option<(usize, usize)>,
}

/// The lines `line`'s rows are counted with in a [`ViewTop`]: a display
/// block's, all of them, whether it is laid out or its source is shown.
fn top_lines(app: &App, cache: &RenderCache, line: usize) -> (usize, usize) {
    let blocks = &app.blocks;
    let block = (blocks.revision == app.buffer.revision)
        .then(|| {
            crate::render::hidden::math_block_at(blocks, line).or_else(|| {
                app.config.markdown.mermaid_renderer.as_deref().filter(|s| !s.is_empty())?;
                crate::render::hidden::mermaid_block_at(blocks, line)
            })
        })
        .flatten();
    match block {
        Some(b) if !b.is_empty() => (b.start, b.end - 1),
        _ => (line, cache.hidden().last_of(line)),
    }
}

/// The rows of the lines `first..=last`.
fn rows_of(cache: &RenderCache, first: usize, last: usize) -> std::ops::Range<usize> {
    let start = cache.line_span(first).start;
    start..cache.line_span(last).end.max(start)
}

/// The [`ViewTop`] for a view that starts at `row`.
fn view_top(app: &App, cache: &RenderCache, row: usize) -> Option<ViewTop> {
    let r = cache.row(row)?;
    let line = r.line();
    let (first, last) = top_lines(app, cache, line);
    let span = rows_of(cache, first, last);
    let text = r.editable && !r.is_spacer();
    Some(ViewTop {
        line,
        first,
        last,
        within: row.saturating_sub(span.start),
        rows: span.len(),
        concealed: cache.is_concealed(line),
        col: text.then_some(r.start_col),
        entering_embed: None,
    })
}

/// The row a [`ViewTop`] is in the rows as they are now. Its line drawn the
/// same way, the row that starts at its column; drawn another way (the
/// cursor reached or left it, a block's source shown or laid out again), as
/// far into its rows as it was.
fn view_top_row(cache: &RenderCache, at: &ViewTop) -> usize {
    let span = rows_of(cache, at.first, at.last);
    if span.is_empty() {
        // Folded away since: where its line is shown.
        return cache.line_rows(at.first).0;
    }
    let shown = !cache.line_span(at.line).is_empty();
    if shown && cache.is_concealed(at.line) == at.concealed && at.col.is_some() {
        let kept = ReadingTop { cursor: Cursor::new(at.line, 0), line: at.line, within: 0, col: at.col };
        if let Some(row) = kept_row(cache, &kept) {
            return row;
        }
    }
    let within = if span.len() == at.rows { at.within } else { at.within * span.len() / at.rows.max(1) };
    span.start + within.min(span.len() - 1)
}

/// A pane's position within a line's drawing. Read-only mode uses it for
/// the viewport top, Normal mode for the cursor inside a drawn block.
/// A reflow above it leaves it at the same place within that line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadingTop {
    /// The source position paired with this row. In read-only mode a drawn
    /// block parks on its opener, while Normal mode parks on the row's source.
    pub cursor: Cursor,
    /// The line that owns the drawing, which may be the source block's opener.
    line: usize,
    /// Which of the line's rows it is, line spacing's included.
    pub(crate) within: usize,
    /// For a row of the line's text, the column of the drawn text it starts
    /// at: what finds it again once the line has wrapped another way.
    col: Option<usize>,
}

/// The [`ReadingTop`] for a view that starts at `row`.
fn reading_top(cache: &RenderCache, row: usize, tab: usize) -> Option<ReadingTop> {
    let r = cache.row(row)?;
    let line = r.line();
    let within = row - cache.line_span(line).start;
    let text = r.editable && !r.is_spacer();
    let col = if text { source_col(cache, line, r.start_col, tab) } else { 0 };
    Some(ReadingTop { cursor: Cursor::new(line, col), line, within, col: text.then_some(r.start_col) })
}

/// Edit mode's [`ReadingTop`] for a view that starts at `row`, kept from
/// frame to frame ([`ScrollAnchor`]): the same, but for the cursor's
/// column, which is left at 0. Nothing reads it, and finding it means
/// measuring the line's text up to the row, the whole of a long wrapped
/// paragraph's on every frame.
fn anchor_at(cache: &RenderCache, row: usize) -> Option<ReadingTop> {
    let r = cache.row(row)?;
    let line = r.line();
    let within = row - cache.line_span(line).start;
    let text = r.editable && !r.is_spacer();
    Some(ReadingTop { cursor: Cursor::new(line, 0), line, within, col: text.then_some(r.start_col) })
}

/// The row a [`ReadingTop`] stands for in the rows as they are now. `None`
/// once its line takes no rows (folded away, or gone).
fn kept_row(cache: &RenderCache, top: &ReadingTop) -> Option<usize> {
    let line = top.line;
    let span = cache.line_span(line);
    if span.is_empty() {
        return None;
    }
    Some(match top.col {
        // The last row of the text starting at or before it. Not `locate`:
        // a column where one row ends and the next starts is the end of
        // the first one to it, as a cursor past a row's last character.
        // The text's rows come first in the line's, in order of their
        // columns, so this is a binary search, not a walk of a long
        // paragraph's rows.
        Some(col) => {
            let before = |r: usize| cache.row(r).is_some_and(|r| r.editable && !r.is_spacer() && r.start_col <= col);
            let (mut lo, mut hi) = (span.start, span.end);
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                if before(mid) {
                    lo = mid + 1;
                } else {
                    hi = mid;
                }
            }
            lo.saturating_sub(1).max(span.start)
        }
        None => span.start + top.within.min(span.len() - 1),
    })
}

#[cfg(test)]
thread_local! {
    pub(crate) static SOURCE_COL_SCANNED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The source column of `line`'s drawn column `display_col`, measured in
/// cells as the line is drawn: where a click there, or a row starting
/// there, puts the cursor.
fn source_col(cache: &RenderCache, line: usize, display_col: usize, tab: usize) -> usize {
    let Some(entry) = cache.entry(line) else { return 0 };
    let len = entry.source.chars().count();
    #[cfg(test)]
    SOURCE_COL_SCANNED.with(|n| n.set(n.get() + len));
    if !cache.is_concealed(line) {
        return display_col.min(len);
    }
    let before: String = entry.cmap.display_text(&entry.source).chars().take(display_col).collect();
    entry.cmap.source_col(&entry.source, text_width(&before, tab), tab).min(len)
}

/// The row the pane's view started at last frame, in the rows as they are
/// now. The previous frame kept where its top was in the text
/// (`App::scroll_anchors`): while the pane's top is still that frame's,
/// it is found again by that position, so a block above or under it that
/// changed height (a Mermaid diagram arriving, or going) leaves the same
/// text on top rather than the same row number.
///
/// A top hidden since (inside a block now laid out, or a fold) is where
/// its line is shown. A top on a row with no text of its own (an embed's,
/// a diagram's) whose line now takes another number of rows is as far
/// into them as it was: an embed whose diagrams arrived keeps about the
/// same part of it on top. A top set since (a scroll command) stands as
/// it is.
fn anchored_top(app: &App, cache: &RenderCache, pane: &crate::render::pane::Pane) -> ScrollTop {
    let previous = pane.scroll.top.get();
    let row = previous.row;
    let anchors = app.scroll_anchors.borrow();
    let Some(ScrollAnchor { at, span: was, .. }) = anchors.get(&pane.id).filter(|a| a.row == row && a.doc == pane.doc) else {
        return previous;
    };
    let line = at.line;
    if cache.entry(line).is_none() {
        return previous; // keep the distance to the deleted top
    }
    let span = cache.line_span(line);
    // Its line starts on the same row and takes as many as it did: the
    // row is that place still, with nothing to look up.
    if span == *was {
        return previous;
    }
    let row = if span.is_empty() {
        cache.line_rows(line).0
    } else if at.col.is_none() && !was.is_empty() {
        span.start + (at.within * span.len() / was.len()).min(span.len() - 1)
    } else {
        kept_row(cache, at).unwrap_or(row)
    };
    ScrollTop { row, eof: previous.eof.map(|e| EofScroll { explicit: false, ..e }) }
}

/// Where a pane's view started in the last frame drawn of it
/// ([`anchored_top`]).
#[derive(Clone, Debug)]
pub struct ScrollAnchor {
    screen_row: usize,
    height: u16,
    /// The row it started at.
    row: usize,
    /// The document the pane showed.
    doc: usize,
    /// The place in the text that row is (its cursor's column is not kept:
    /// [`anchor_at`]).
    at: ReadingTop,
    /// The rows that place's line took.
    span: std::ops::Range<usize>,
}

/// The row to keep in view. A reader keeps the row they scrolled to.
/// A Normal-mode cursor keeps its drawn row while it remains on that
/// row's source line. A jump can discard the saved row even when it lands
/// on the same source position (`App::forget_reading`).
fn view_row(app: &App, cache: &RenderCache, cursor: Cursor, cursor_row: usize, kept: Option<ReadingTop>) -> usize {
    if app.view {
        return kept.filter(|top| (top.cursor.line, top.cursor.col) == (cursor.line, cursor.col))
            .and_then(|top| kept_row(cache, &top)).unwrap_or(cursor_row);
    }
    if !app.cursor_line_rendered() {
        return cursor_row;
    }
    drawn_cursor_row(cache, cursor, cursor_row, kept)
}

fn drawn_cursor_row(cache: &RenderCache, cursor: Cursor, cursor_row: usize, kept: Option<ReadingTop>) -> usize {
    if let Some(row) = kept_drawn_row(cache, cursor, kept) {
        return row;
    }
    // A source jump or Esc from Insert can land inside a block. Find the
    // drawing's row for that source line when one exists.
    let first = cache.line_span(cursor.line).start;
    if drawn_row(cache, first).is_some_and(|(line, _)| line == cursor.line) {
        return first;
    }
    if let Some((line, _)) = drawn_row(cache, cursor_row) {
        if cursor.line > line {
            for row in cache.line_span(line) {
                if drawn_row(cache, row).is_some_and(|(_, index)| cache.drawn_source_line(line, index) == cursor.line) {
                    return row;
                }
            }
        }
    }
    cursor_row
}

/// The drawn row `kept` holds while the cursor is still on that row's
/// source line: where a Normal-mode cursor in a drawn block is shown.
fn kept_drawn_row(cache: &RenderCache, cursor: Cursor, kept: Option<ReadingTop>) -> Option<usize> {
    let row = kept.filter(|top| top.cursor.line == cursor.line).and_then(|top| kept_row(cache, &top))?;
    drawn_row(cache, row)
        .is_some_and(|(line, index)| cache.drawn_source_line(line, index) == cursor.line)
        .then_some(row)
}

/// The line and row index of `row` when it is a drawn block's row, not
/// one of text: a laid-out math row, a diagram's, an embed's.
fn drawn_row(cache: &RenderCache, row: usize) -> Option<(usize, usize)> {
    let visual = cache.row(row)?;
    let line = visual.line();
    let index = visual.embedded()?;
    // A renderer diagnostic sits above raw Mermaid, and is not navigable
    // as a block row. It has no matching math, diagram or expansion row.
    cache.diagram_status(line).is_none().then_some((line, index))
}

/// The [`ReadingTop`] that keeps the cursor on drawn `row`, its cursor at
/// the start of the row's source line.
fn drawn_top(cache: &RenderCache, row: usize, tab: usize) -> Option<ReadingTop> {
    let (line, index) = drawn_row(cache, row)?;
    let mut top = reading_top(cache, row, tab)?;
    top.cursor = Cursor::new(cache.drawn_source_line(line, index), 0);
    Some(top)
}

/// `j`, `k`, `gg`, `G` and the page motions in Normal mode when they start
/// on, pass through or end on a drawn block's rows (laid-out math, a
/// Mermaid diagram, an expanded embed): each drawn row counts as a line,
/// the other lines once each, spacing not at all. The cursor goes to the row's source line
/// ([`RenderCache::drawn_source_line`]) and the [`ReadingTop`] returned
/// keeps the row itself. `None` when no drawn row is touched, so the motion
/// is made as on the source.
pub(crate) fn drawn_motion(
    app: &App, area: Rect, motion: crate::text::motion::Motion, count: usize,
) -> Option<(Cursor, Option<ReadingTop>)> {
    use crate::text::motion::Motion;
    let down = match motion {
        Motion::Down | Motion::BufferEnd | Motion::HalfPageDown | Motion::PageDown => true,
        Motion::Up | Motion::BufferStart | Motion::HalfPageUp | Motion::PageUp => false,
        _ => return None,
    };
    let rect = focused_rect(app, area)?;
    if rect.width == 0 || rect.height == 0 {
        return None;
    }
    let lay = Layout::compute(&app.config.layout, rect.width, rect.height, 0);
    // `Ctrl-d` `Ctrl-u` step half a page of these lines, `Ctrl-f` `Ctrl-b`
    // a page, as they step source lines elsewhere.
    let height = usize::from(lay.height).max(1);
    let (motion, count) = match motion {
        Motion::HalfPageDown => (Motion::Down, (height / 2).max(1)),
        Motion::HalfPageUp => (Motion::Up, (height / 2).max(1)),
        Motion::PageDown => (Motion::Down, height),
        Motion::PageUp => (Motion::Up, height),
        other => (other, count),
    };
    let mut cache = app.cache.borrow_mut();
    cache.sync(app, lay.measure);
    let cursor = app.buffer.cursor;
    let tab = app.config.editor.tab_width;
    let first = cache.line_rows(0).0;
    let last = cache.line_rows(app.buffer.last_line()).1;
    let row = cache.locate(cursor.line, cursor.col).0;
    let mut row = view_row(app, &cache, cursor, row, app.reading_top(app.focus_pane));
    if matches!(motion, Motion::BufferStart | Motion::BufferEnd) {
        let target = if down { last } else { first };
        let top = drawn_top(&cache, target, tab)?;
        return Some((top.cursor, Some(top)));
    }
    let on_block = |row| drawn_row(&cache, row).is_some();
    let mut touched = on_block(row);
    for _ in 0..count {
        let visual = cache.row(row)?;
        let (start, end) = cache.line_rows(visual.line());
        let next = if down {
            if on_block(row) { row + 1 } else { end + 1 }
        } else {
            let pivot = if on_block(row) { row } else { start };
            let Some(prev) = pivot.checked_sub(1) else { break };
            prev
        };
        let mut next = next;
        while cache.row(next).is_some_and(|row| row.is_spacer()) {
            let Some(step) = (if down { next.checked_add(1) } else { next.checked_sub(1) }) else { break };
            next = step;
        }
        if !(first..=last).contains(&next) {
            break;
        }
        row = next;
        touched |= on_block(row);
    }
    if !touched {
        return None;
    }
    if let Some(top) = drawn_top(&cache, row, tab) {
        return Some((top.cursor, Some(top)));
    }
    let top = reading_top(&cache, row, tab)?;
    let distance = cursor.line.abs_diff(top.cursor.line);
    let target = crate::text::motion::resolve(&app.buffer, motion, distance, 1, false, tab)
        .map_or(cursor, |resolved| resolved.target);
    Some((target, None))
}

/// `H`, `M` or `L` when the screen row they name is a drawn block's: the
/// cursor goes onto that row, as `j` and `k` would put it there. `None` for
/// a row of text, where the line motion is made as before.
pub(crate) fn drawn_screen_row(
    app: &App, area: Rect, motion: crate::text::motion::Motion,
) -> Option<(Cursor, ReadingTop)> {
    use crate::text::motion::Motion;
    let cfg = &app.config;
    let rect = focused_rect(app, area)?;
    let lay = Layout::compute(&cfg.layout, rect.width, rect.height, 0);
    let mut cache = app.cache.borrow_mut();
    cache.sync(app, lay.measure);
    let top = focused_top(app, &cache, &lay);
    let last = (top + usize::from(lay.height)).min(cache.total_rows()).checked_sub(1)?;
    let off = (cfg.editor.scroll_off as usize).min(last.saturating_sub(top) / 2);
    let row = match motion {
        Motion::ScreenTop => top + off,
        Motion::ScreenMiddle => (top + last) / 2,
        Motion::ScreenBottom => last - off,
        _ => return None,
    };
    let top = drawn_top(&cache, row, cfg.editor.tab_width)?;
    Some((top.cursor, top))
}

/// `Ctrl-d` `Ctrl-u` `Ctrl-f` `Ctrl-b` `H` `M` `L` outside typewriter and
/// read-only mode, as Neovim 0.11's `pagescroll` and `nv_scroll` make them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PageMotion {
    /// `Ctrl-d` `Ctrl-u`: the view and the cursor move `rows` screen rows
    /// (Neovim's 'scroll').
    Half { down: bool, rows: usize },
    /// `Ctrl-f` `Ctrl-b`: `count` pages, two lines kept from the last.
    Page { down: bool, count: usize },
    /// `H` and `L` with their count, and `M`.
    Top(usize),
    Middle,
    Bottom(usize),
}

/// Where a page or screen motion leaves the cursor. The view is already
/// set when it is returned.
pub(crate) struct PageLanding {
    pub cursor: Cursor,
    pub kept: Option<ReadingTop>,
    /// The source line of the row it went to, which an operator takes.
    pub line: usize,
}

/// The rows of a pane as Neovim's page motions count them. A unit is one
/// of its lines: a line's rows (a wrapped line whole while it fits the
/// pane), a drawn block's row, or a row of a line taller than the pane.
/// Line spacing belongs to the line above it.
struct Units<'a> {
    cache: &'a RenderCache,
    height: usize,
    /// One past the last row of text.
    end: usize,
    /// Page motions traverse oversized lines by row. Ctrl-e/y skip
    /// the entire line even when only its first rows fit.
    whole: bool,
}

impl Units<'_> {
    fn of(&self, row: usize) -> Range<usize> {
        let mut row = row.min(self.end.saturating_sub(1));
        while row > 0 && self.cache.row(row).is_some_and(|r| r.is_spacer()) {
            row -= 1;
        }
        let placement = Placement { cache: self.cache, height: self.height, end: self.end, pad: 0 };
        let span = if self.whole { placement.whole_line(row) } else { placement.span(row) };
        let mut end = span.end;
        while end < self.end && self.cache.row(end).is_some_and(|r| r.is_spacer()) {
            end += 1;
        }
        span.start..end.clamp(span.start + 1, self.end.max(span.start + 1))
    }

    fn rows(&self, unit: usize) -> usize {
        self.of(unit).len()
    }

    fn next(&self, unit: usize) -> Option<usize> {
        Some(self.of(unit).end).filter(|&next| next < self.end)
    }

    fn prev(&self, unit: usize) -> Option<usize> {
        unit.checked_sub(1).map(|row| self.of(row).start)
    }

    /// `n` units on from `unit`, or `end` when there are not that many.
    fn advance(&self, mut unit: usize, n: usize) -> usize {
        for _ in 0..n {
            match self.next(unit) {
                Some(next) => unit = next,
                None => return self.end,
            }
        }
        unit
    }

    /// `n` units back from `unit`, or the first.
    fn retreat(&self, mut unit: usize, n: usize) -> usize {
        for _ in 0..n {
            match self.prev(unit) {
                Some(prev) => unit = prev,
                None => break,
            }
        }
        unit
    }

    /// The first unit not wholly shown in a view from `top` (Neovim's
    /// `w_botline`), or `end` when the last line is.
    fn botline(&self, top: usize) -> usize {
        let mut row = top;
        while row < self.end {
            let unit = self.of(row);
            if unit.end > top + self.height {
                return unit.start;
            }
            row = unit.end;
        }
        self.end
    }

    /// The last unit wholly shown from `top` (`w_botline - 1`).
    fn last_shown(&self, top: usize) -> usize {
        let first = self.of(top).start;
        match self.botline(top) {
            bot if bot > first => self.of(bot - 1).start,
            _ => first,
        }
    }

    /// Neovim's `cursor_correct`: the unit the cursor moves to so that
    /// `so` lines of context show above and below it in the view from
    /// `top`, as far as the view allows.
    fn cursor_correct(&self, top: usize, cursor: usize, so: usize) -> usize {
        let first = self.of(top).start;
        let (mut above_wanted, mut below_wanted) = (so, so);
        if first == 0 {
            above_wanted = 0;
            below_wanted = below_wanted.min(self.height / 2);
        }
        let bot = self.botline(top);
        if bot >= self.end {
            below_wanted = 0;
            above_wanted = above_wanted.min((self.height - 1) / 2);
        }
        // Enough lines of context already: Neovim counts these in lines.
        let low = if bot >= self.end { self.end } else { self.retreat(bot, below_wanted) };
        if cursor >= self.advance(first, above_wanted) && cursor < low {
            return cursor;
        }
        let mut top_unit = first;
        let mut bottom = (bot > first).then(|| self.of(bot - 1).start);
        let (mut above, mut below) = (0, 0);
        while let Some(b) = bottom.filter(|&b| (above < above_wanted || below < below_wanted) && top_unit < b) {
            if below < below_wanted && (below <= above || above >= above_wanted) {
                below += self.rows(b);
                bottom = self.prev(b);
                if bottom.is_none() {
                    break;
                }
            }
            if above < above_wanted && (above < below || below >= below_wanted) {
                above += self.rows(top_unit);
                top_unit = self.of(top_unit).end;
            }
        }
        match bottom {
            None => top_unit,
            Some(b) if top_unit == b => top_unit,
            Some(b) if top_unit > b => b,
            Some(b) => {
                if cursor < top_unit && first > 0 {
                    top_unit
                } else if cursor > b && bot < self.end {
                    b
                } else {
                    cursor
                }
            }
        }
    }

    /// Scroll `count` rows as `scroll_with_sms` does: by screen rows, then
    /// on toward a whole line. A top that went past a line's start goes
    /// back toward it, one still in the line it started in on to the next
    /// (going up, the other way round, one line later). Also returns the
    /// rows this added to the count.
    ///
    /// Going back, Neovim's count is one row short when two or more rows
    /// of the line are hidden: the top is left one row into the line, the
    /// cursor counted from there, and the line then drawn whole
    /// ([`Units::settle_top`]).
    fn scroll(&self, top: usize, count: usize, down: bool) -> (usize, isize) {
        let from = self.of(top).start;
        let new = match down {
            true => (top + count).min(self.end.saturating_sub(1)).max(top),
            false => top.saturating_sub(count),
        };
        let unit = self.of(new);
        let hidden = new - unit.start;
        let back = if hidden >= 2 { hidden - 1 } else { hidden };
        let onward = (unit.end - new) as isize;
        if hidden == 0 {
            (new, 0)
        } else if down && unit.start != from {
            (new - back, -(back as isize))
        } else if down && unit.end < self.end {
            (unit.end, onward)
        } else if down {
            // Into the last line: it cannot go on, and shows whole.
            (unit.start, -(hidden as isize))
        } else if unit.start != from && self.prev(from) != Some(unit.start) {
            (unit.end, -onward)
        } else {
            (new - back, back as isize)
        }
    }

    /// The top Neovim draws after a scroll left `top` partway into a line:
    /// without 'smoothscroll' the line shows whole, and the view then
    /// moves only if the cursor lacks context below (`update_topline`).
    fn settle_top(&self, top: usize, cursor: usize, so: usize) -> usize {
        let whole = self.of(top).start;
        match whole == top {
            true => top,
            false => Placement { cache: self.cache, height: self.height, end: self.end, pad: so }.place(whole, cursor),
        }
    }

    /// `get_scroll_overlap`: the rows a page scrolls, two lines short of
    /// the pane when they fit, so the last two lines stay in view.
    fn page_rows(&self, top: usize, down: bool) -> usize {
        let height = self.height as isize;
        let min = height - 2;
        let first = self.of(top).start;
        let bot = self.botline(top);
        if (!down && first == 0) || (down && bot >= self.end) {
            return self.height;
        }
        const NONE: isize = isize::MAX / 4;
        let mut at = if down { Some(bot) } else { self.prev(first) };
        let rows = |at: Option<usize>| at.map_or(NONE, |unit| self.rows(unit) as isize);
        let step = |at: Option<usize>| at.and_then(|unit| if down { self.prev(unit) } else { self.next(unit) });
        let h1 = rows(at);
        if h1 > min {
            return self.height;
        }
        at = step(at);
        let h2 = rows(at);
        if h2 == NONE || h2 + h1 > min {
            return self.height;
        }
        at = step(at);
        let h3 = rows(at);
        if h3 == NONE || h3 + h2 > min {
            return self.height;
        }
        at = step(at);
        let h4 = rows(at);
        if h4 == NONE || h4 + h3 + h2 > min || h3 + h2 + h1 > min {
            self.height - 1
        } else {
            self.height.saturating_sub(2)
        }
    }

    /// `nv_screengo`: `rows` screen rows on from `row`, as far as the text
    /// goes, onto a row the cursor can stand on.
    fn screen_rows(&self, row: usize, rows: isize, down: bool) -> usize {
        let rows = rows.max(0) as usize;
        let mut to = if down { (row + rows).min(self.end.saturating_sub(1)) } else { row.saturating_sub(rows) };
        while to > 0 && self.cache.row(to).is_some_and(|r| r.is_spacer()) {
            to -= 1;
        }
        to
    }

    /// The line `M` goes to: the one at the middle of the rows the text
    /// takes in the view.
    fn middle(&self, top: usize) -> usize {
        let first = self.of(top).start;
        // Rows below the last whole line: past the end, or left by a
        // line that does not fit (Neovim's `w_empty_rows`).
        let empty = self.height.saturating_sub(self.botline(top).saturating_sub(top));
        let half = (self.height - empty).div_ceil(2);
        let (mut unit, mut used, mut before) = (first, 0, None);
        while self.next(unit).is_some() {
            used += self.rows(unit);
            if used >= half {
                break;
            }
            before = Some(unit);
            unit = self.of(unit).end;
        }
        match before {
            Some(_) if unit != first && used > self.height => self.prev(unit).unwrap_or(first),
            _ => unit,
        }
    }
}

/// The focused pane's text height in rows.
pub(crate) fn text_height(app: &App, area: Rect) -> Option<usize> {
    Some(pane_text_height(app, focused_rect(app, area)?))
}

/// The text height in rows of a pane drawn in `rect`.
pub(crate) fn pane_text_height(app: &App, rect: Rect) -> usize {
    let lay = Layout::compute(&app.config.layout, rect.width, rect.height, 0);
    usize::from(lay.height).max(1)
}

/// Make a page or screen motion as Neovim does, in the rows the last
/// frame drew: the view moves, then the cursor, then the cursor moves in
/// to keep `scroll_off` lines of context ([`Units::cursor_correct`]).
/// Under an operator (`operator`) `H` and `L` name their line without
/// that correction, and nothing moves. `None` when nothing would move,
/// where Neovim beeps.
pub(crate) fn page_motion(app: &App, area: Rect, motion: PageMotion, operator: bool) -> Option<PageLanding> {
    let rect = focused_rect(app, area)?;
    let pane = app.layout.pane(app.focus_pane)?;
    let lay = Layout::compute(&app.config.layout, rect.width, rect.height, 0);
    if rect.width == 0 || lay.height == 0 {
        return None;
    }
    let mut cache = app.cache.borrow_mut();
    cache.sync(app, lay.measure);
    if cache.total_rows() == 0 {
        return None;
    }
    let cursor = app.buffer.cursor;
    let tw = app.config.editor.tab_width;
    let so = usize::from(app.config.editor.scroll_off);
    let height = usize::from(lay.height).max(1);
    let row = shown_cursor_row(app, &cache, cursor);
    let top = pane_top(app, &cache, &lay, app, cursor.line, row, anchored_top(app, &cache, pane)).row;
    let end = cache.line_rows(app.buffer.last_line()).1 + 1;
    let units = Units { cache: &cache, height, end, whole: false };

    // The view's new top, the row the cursor goes to (with the row it
    // left when it moved by screen rows), and whether to correct it.
    let (new_top, target, from) = match motion {
        PageMotion::Half { down, rows } => {
            let mut count = rows.min(height) as isize;
            let mut cursor_rows = count;
            if down {
                // Not past the end: the last line stops at the bottom.
                let rest = (end as isize - top as isize).min(height as isize + count);
                if rest < height as isize + count {
                    count = rest - height as isize;
                }
            }
            let mut new_top = top;
            if count > 0 {
                let (scrolled, more) = units.scroll(top, count as usize, down);
                new_top = scrolled;
                cursor_rows += more;
            }
            let to = units.screen_rows(row, cursor_rows, down);
            (new_top, to, Some(row))
        }
        PageMotion::Page { down, count } => {
            let rows = count.saturating_mul(units.page_rows(top, down));
            let (new_top, _) = units.scroll(top, rows, down);
            let to = match new_top != top {
                false => row,
                true if down => units.of(new_top).start,
                true => units.last_shown(new_top),
            };
            (new_top, to, None)
        }
        PageMotion::Top(count) => {
            let first = units.of(top).start;
            let to = match units.advance(first, count.saturating_sub(1)) {
                to if to >= end => units.of(end - 1).start,
                to => to,
            };
            (top, to, None)
        }
        PageMotion::Middle => (top, units.middle(top), None),
        PageMotion::Bottom(count) => (top, units.retreat(units.last_shown(top), count.saturating_sub(1)), None),
    };
    let correct = match motion {
        PageMotion::Half { .. } | PageMotion::Page { .. } => so > 0,
        _ => !operator,
    };
    let unit = units.of(target).start;
    let corrected = if correct { units.cursor_correct(new_top, unit, so) } else { unit };
    let line_of = |row: usize| match drawn_row(&cache, row) {
        Some((line, index)) => cache.drawn_source_line(line, index),
        None => cache.row(row).map_or(cursor.line, |r| r.line()),
    };
    if operator {
        return Some(PageLanding { cursor, kept: None, line: line_of(corrected) });
    }
    let hi = (new_top + height - 1).min(cache.total_rows() - 1);
    let goal = crate::text::motion::goal_cells(&app.buffer, cursor, tw);
    let at_goal = |line: usize, goal: usize| Cursor {
        line, col: crate::text::motion::col_at_cells(&app.buffer, line, goal, tw),
        goal_col: cursor.goal_col, goal_cells: Some(goal),
    };
    // A line's first row takes the goal, as `coladvance` does: the one
    // `Ctrl-d` `Ctrl-u` moved by screen rows, else the cursor's own, as
    // Neovim's 'nostartofline'. A later row of a line taller than the pane
    // is reached at its start.
    let first_row = |row: usize| cache.row(row).is_some_and(|r| cache.locate(r.line(), 0).0 == row);
    let (landed, kept) = match from {
        Some(from) if corrected == unit => screen_cursor(app, &cache, from, target, hi)?,
        Some(from) => match (cursor_on_row(app, &cache, corrected, hi)?, screen_goal(app, &cache, from, target)) {
            ((landed, None), Some(goal)) if first_row(corrected) => (at_goal(landed.line, goal), None),
            (landed, _) => landed,
        },
        None => match cursor_on_row(app, &cache, corrected, hi)? {
            (landed, None) if first_row(corrected) => (at_goal(landed.line, goal), None),
            landed => landed,
        },
    };
    let landed_row = if kept.is_some() { corrected } else { cache.locate(landed.line, landed.col).0 };
    let new_top = units.settle_top(new_top, landed_row, so);
    let kept_before = app.reading_top(app.focus_pane);
    if new_top == top && (landed.line, landed.col) == (cursor.line, cursor.col) && kept == kept_before {
        return None;
    }
    let window = Window::of(app, &cache, &lay);
    remember_top(app, &cache, pane, window.scroll(new_top, landed), landed_row, lay.height);
    Some(PageLanding { cursor: landed, kept, line: line_of(corrected) })
}

/// The goal a cursor moved by screen rows from row `from` to row `to`
/// has, as `nv_screengo` leaves Neovim's `curswant`: the same cell of the
/// row it reaches as of the row it left. `None` unless both are rows of
/// plain text, where [`cursor_on_row`] places it.
fn screen_goal(app: &App, cache: &RenderCache, from: usize, to: usize) -> Option<usize> {
    use crate::text::motion::{goal_cells, goal_start_cells};
    let tw = app.config.editor.tab_width;
    let (source, target) = (cache.row(from)?, cache.row(to)?);
    // Drawn as its source: not concealed, or with nothing to conceal.
    let plain = |row: &crate::render::layout::VisualRow| {
        let line = row.line();
        row.editable && !row.is_spacer() && row.embedded().is_none()
            && (!cache.is_concealed(line) || cache.entry(line).is_some_and(|e| e.cmap.ops.is_empty()))
    };
    if !plain(&source) || !plain(&target) || (app.cursor_line_rendered() && drawn_top(cache, to, tw).is_some()) {
        return None;
    }
    let goal = goal_cells(&app.buffer, app.buffer.cursor, tw);
    if goal == Cursor::LINE_END {
        return Some(goal);
    }
    let cells_at = |line: usize, col: usize| goal_start_cells(&app.buffer, Cursor::new(line, col), tw);
    let within = goal.saturating_sub(cells_at(source.line(), source.start_col));
    Some(cells_at(target.line(), target.start_col) + within)
}

/// The cursor moved by screen rows from row `from` to row `to`, at its
/// [`screen_goal`], and kept inside the row it reached.
fn screen_cursor(app: &App, cache: &RenderCache, from: usize, to: usize, hi: usize) -> Option<(Cursor, Option<ReadingTop>)> {
    use crate::text::motion::col_at_cells;
    let Some(goal) = screen_goal(app, cache, from, to) else {
        return cursor_on_row(app, cache, to, hi);
    };
    let cursor = app.buffer.cursor;
    let tw = app.config.editor.tab_width;
    let target = cache.row(to)?;
    let line = target.line();
    let last_row = cache.row(to + 1).is_none_or(|r| r.line() != line || r.is_spacer() || r.embedded().is_some());
    let mut col = col_at_cells(&app.buffer, line, goal, tw);
    if goal == Cursor::LINE_END && !last_row {
        col = target.end_col.saturating_sub(1).max(target.start_col);
    } else if goal != Cursor::LINE_END {
        col = col.max(target.start_col);
        if !last_row {
            col = col.min(target.end_col.saturating_sub(1).max(target.start_col));
        }
    }
    Some((Cursor { line, col, goal_col: cursor.goal_col, goal_cells: Some(goal) }, None))
}

/// Resolve an unparked cursor on a drawn block to the source of the row
/// it points at before Insert changes the index.
pub(crate) fn drawn_edit_line(app: &App, area: Rect) -> Option<usize> {
    let rect = focused_rect(app, area)?;
    let lay = Layout::compute(&app.config.layout, rect.width, rect.height, 0);
    let mut cache = app.cache.borrow_mut();
    cache.sync(app, lay.measure);
    let cursor = app.buffer.cursor;
    let (row, _) = cache.locate(cursor.line, cursor.col);
    let row = view_row(app, &cache, cursor, row, app.reading_top(app.focus_pane));
    let (line, index) = drawn_row(&cache, row)?;
    Some(cache.drawn_source_line(line, index))
}

/// The source lines drawn as one block that holds `line`: a laid-out
/// display math block or Mermaid fence, delimiters included, or an expanded
/// embed's `![[…]]` line. `None` for a line drawn as text.
/// Normal-mode operators take such a block whole (`App::drawn_block_command`).
fn drawn_unit(app: &App, cache: &RenderCache, line: usize) -> Option<std::ops::Range<usize>> {
    use crate::render::hidden;
    let blocks = &app.blocks;
    let drawn = |owner: usize| {
        cache.line_span(owner).any(|row| drawn_row(cache, row).is_some_and(|(at, _)| at == owner))
    };
    if let Some(block) = hidden::math_block_at(blocks, line).or_else(|| hidden::mermaid_block_at(blocks, line)) {
        return drawn(block.start).then_some(block);
    }
    drawn(line).then(|| line..line + 1)
}

/// Run `f` with a lookup from a source line to the drawn block holding it
/// ([`drawn_unit`]), the focused pane's rows brought up to date once.
/// `None` when the pane has no room to lay anything out.
pub(crate) fn with_drawn_units<R>(
    app: &App, area: Rect, f: impl FnOnce(&dyn Fn(usize) -> Option<std::ops::Range<usize>>) -> R,
) -> Option<R> {
    let rect = focused_rect(app, area)?;
    if rect.width == 0 || rect.height == 0 {
        return None;
    }
    let lay = Layout::compute(&app.config.layout, rect.width, rect.height, 0);
    let mut cache = app.cache.borrow_mut();
    cache.sync(app, lay.measure);
    let unit = |line| drawn_unit(app, &cache, line);
    Some(f(&unit))
}

/// The rows `scroll_offset` may scroll through. In read-only mode they end
/// with the last line's own: the empty line after a final newline has a
/// row too, but the cursor never stands on it, so a view that started
/// there could not be kept. Drawing and scrolling both end here.
fn scroll_end(app: &App, last_line: usize, cache: &RenderCache) -> usize {
    let total = cache.total_rows();
    if !app.view {
        return total;
    }
    (cache.line_rows(last_line).1 + 1).min(total)
}

/// Read-only mode's view of the focused pane, moved: `to` gets the row the
/// view starts at now, the last row it can start at (the one that shows
/// the last line of the text at the bottom) and the pane's height, and
/// answers with the row to start at, or `None` to leave the view as it
/// is. The answer is clamped to the text. Returns the new top, and where
/// it is kept.
///
/// Rows, not lines: every row is reachable, a laid-out display block's,
/// an embed's and a wrapped line's included.
pub fn reading_view(
    app: &App,
    area: Rect,
    to: impl FnOnce(usize, usize, usize) -> Option<usize>,
) -> Option<(usize, ReadingTop)> {
    let cfg = &app.config;
    let rect = focused_rect(app, area)?;
    // No frame yet, or a pane squeezed to nothing: there is no view to move.
    if rect.width == 0 || rect.height == 0 {
        return None;
    }
    let lay = Layout::compute(&cfg.layout, rect.width, rect.height, 0);

    let mut cache = app.cache.borrow_mut();
    cache.sync(app, lay.measure);

    if cache.total_rows() == 0 {
        return None;
    }
    let height = (lay.height as usize).max(1);
    let last_top = scroll_end(app, app.buffer.last_line(), &cache).saturating_sub(height);
    let cursor = app.buffer.cursor;
    let (cursor_row, _) = cache.locate(cursor.line, cursor.col);
    let row = view_row(app, &cache, cursor, cursor_row, app.reading_top(app.focus_pane));
    let top = to(row, last_top, height)?.min(last_top);
    Some((top, reading_top(&cache, top, cfg.editor.tab_width)?))
}

/// `zt` `zz` `zb`: the focused pane's top row that puts the cursor's line at
/// the top, middle or bottom of it. The top and bottom keep `scroll_off`
/// rows between the line and the edge, as vim's do; near the start of the
/// document the top cannot go above the first row. A wrapped line is placed
/// whole where it fits.
pub fn cursor_line_at(app: &App, area: Rect, to: crate::input::action::ScrollTo) -> Option<ScrollTop> {
    use crate::input::action::ScrollTo;
    let cfg = &app.config;
    let rect = focused_rect(app, area)?;
    let lay = Layout::compute(&cfg.layout, rect.width, rect.height, 0);

    let mut cache = app.cache.borrow_mut();
    cache.sync(app, lay.measure);
    if cache.total_rows() == 0 {
        return None;
    }
    let height = (lay.height as usize).max(1);
    let pad = (cfg.editor.scroll_off as usize).min(height.saturating_sub(1) / 2);
    let (cursor_row, _) = cache.locate(app.buffer.cursor.line, app.buffer.cursor.col);
    let cursor_row = view_row(app, &cache, app.buffer.cursor, cursor_row, app.reading_top(app.focus_pane));
    // On a drawn block's row in Normal mode, that row is the line `j` and
    // `k` stepped to, so it is what goes to the top, middle or bottom.
    let (first, last) = if !app.view && app.cursor_line_rendered() && drawn_row(&cache, cursor_row).is_some() {
        (cursor_row, cursor_row)
    } else {
        cache.line_rows(app.buffer.cursor.line)
    };
    if last - first < height {
        let end = last_reachable(app, &cache, app.buffer.last_line()) + 1;
        let placement = Placement { cache: &cache, height, end, pad: usize::from(cfg.editor.scroll_off) };
        let cursor = first..last + 1;
        let top = match to {
            ScrollTo::Top => placement.context_top(cursor),
            ScrollTo::Middle => {
                let top = placement.halfway_lines(cursor.clone(), false, true);
                // A changed center in a full pane still needs upper
                // context. Keep an existing center or space below EOF.
                let old = app.layout.pane(app.focus_pane)?.scroll.top.get().row;
                if top + height <= end && top + pad > first && top != old {
                    placement.context_top(cursor)
                } else {
                    top
                }
            }
            ScrollTo::Bottom => {
                // Pack whole lines above the cursor, then scroll just
                // enough whole lines to provide context below it.
                let start = cursor.end.saturating_sub(height);
                let old = if start == 0 { 0 } else { placement.whole_line(start - 1).end };
                let top = placement.scroll_bottom(old, cursor.clone());
                // Recheck upper context if the new bottom placement
                // forced a halfway landing in a crowded pane.
                if top != old && top + pad > first {
                    let context = placement.context_top(cursor);
                    if context + pad > first { context } else { top }
                } else {
                    top
                }
            }
        };
        return Some(Window::of(app, &cache, &lay).scroll(top, app.buffer.cursor));
    }
    let top = match to {
        ScrollTo::Top => first.saturating_sub(pad),
        ScrollTo::Middle => ((first + last) / 2).saturating_sub(height.saturating_sub(1) / 2),
        ScrollTo::Bottom => (last + pad + 1).saturating_sub(height),
    };
    // A line taller than the pane: the cursor's own row has to stay on it,
    // which is the line `scroll_offset` would otherwise pull the view back to.
    let lo = (cursor_row + pad + 1).saturating_sub(height);
    let hi = cursor_row.saturating_sub(pad);
    Some(Window::of(app, &cache, &lay).scroll(top.clamp(lo, hi.max(lo)), app.buffer.cursor))
}

/// The rect the focused pane occupies.
fn focused_rect(app: &App, area: Rect) -> Option<Rect> {
    app.layout
        .geometry(pane_area(app, area))
        .panes
        .into_iter()
        .find(|(id, _)| *id == app.focus_pane)
        .map(|(_, r)| r)
}

/// Which pane a screen position falls in, if any.
pub fn pane_at(app: &App, area: Rect, col: u16, row: u16) -> Option<crate::render::pane::PaneId> {
    app.layout
        .geometry(pane_area(app, area))
        .panes
        .into_iter()
        .find(|(_, r)| col >= r.x && col < r.right() && row >= r.y && row < r.bottom())
        .map(|(id, _)| id)
}

/// Map a screen position (a mouse click) back to a buffer `Cursor`, recomputing
/// the same geometry the renderer used. Returns `None` when the click is outside
/// the text area. Inverts the clicked line's conceal map so a click on a
/// concealed line lands on the right source column.
///
/// The caller is expected to have focused the clicked pane first (`pane_at`),
/// so this reads the focused pane's geometry and document.
#[cfg(test)]
pub fn locate_click(app: &App, area: Rect, col: u16, row: u16) -> Option<Cursor> {
    locate_click_with_row(app, area, col, row).map(|(cursor, _)| cursor)
}

pub(crate) fn locate_click_with_row(app: &App, area: Rect, col: u16, row: u16) -> Option<(Cursor, Option<ReadingTop>)> {
    locate(app, area, col, row, false)
}

/// `locate_click` for a position reached mid-drag: outside the text area it
/// clamps to the nearest edge rather than refusing. A selection dragged past
/// the top or bottom of the pane should go on extending to the row the pointer
/// is level with — freezing at the last cell that happened to be inside reads
/// as the drag having broken.
pub fn locate_drag(app: &App, area: Rect, col: u16, row: u16) -> Option<Cursor> {
    locate(app, area, col, row, true).map(|(cursor, _)| cursor)
}

fn locate(app: &App, area: Rect, col: u16, row: u16, clamp: bool) -> Option<(Cursor, Option<ReadingTop>)> {
    let cfg = &app.config;
    let rect = focused_rect(app, area)?;
    // A pane squeezed to nothing (a tiny terminal, a split in a narrow one) has
    // no cell to land on, and the clamps below would get `min > max`.
    if rect.width == 0 || rect.height == 0 {
        return None;
    }
    // A click outside the pane — in the tree sidebar, say — is not a position.
    if !clamp && (col < rect.x || col >= rect.right() || row < rect.y || row >= rect.bottom()) {
        return None;
    }
    let col = col.clamp(rect.x, rect.right().saturating_sub(1));
    let row = row.clamp(rect.y, rect.bottom().saturating_sub(1));
    let ex = rect.x;
    let lay = Layout::compute(&cfg.layout, rect.width, rect.height, 0);

    let mut cache = app.cache.borrow_mut();
    cache.sync(app, lay.measure);

    let top = focused_top(app, &cache, &lay);

    if lay.height == 0 {
        return None;
    }
    let screen_row = if row < rect.y + lay.top {
        if !clamp {
            return None;
        }
        0
    } else {
        (row - rect.y - lay.top) as usize
    };
    let last = lay.height as usize - 1;
    if screen_row > last && !clamp {
        return None;
    }
    let screen_row = screen_row.min(last);
    // Dragging below the end of a short document lands past the last row; that
    // is the end of the text, not a miss.
    let vr = match cache.row(top + screen_row) {
        Some(vr) => vr,
        None if clamp => cache.row(cache.total_rows().checked_sub(1)?)?,
        None => return None,
    };
    let line = vr.line();

    // A click on transcluded content has no column to land on — that text is
    // in another file. It selects the `![[…]]` line that produced it, which is
    // the only thing here the reader can actually edit.
    if !vr.editable {
        if !app.view && app.reveal() == crate::app::Reveal::Insert && app.line_rendered(line) {
            if let Some(top) = drawn_top(&cache, top + screen_row, cfg.editor.tab_width) {
                return Some((top.cursor, Some(top)));
            }
        }
        return Some((Cursor::new(line, 0), None));
    }

    // Use the same row origin as the renderer.
    let entry = cache.entry(line)?;
    let concealed = cache.is_concealed(line);
    let left = line_left(app, &cache, &lay, line, vr.start_col);
    let hang = hang_x(app, &cache, &lay, &vr);
    let raw_click_x = col.saturating_sub(ex + left + hang);

    // Undo whatever offset `text_align` drew this row with, so the click
    // still lands on the character under the pointer rather than wherever
    // `Left` would have put it.
    let table = matches!(app.blocks.kinds.get(line), Some(BlockKind::Table));
    let fenced = in_fence(&cache, line);
    let display_text = if concealed { entry.cmap.display_text(&entry.source) } else { entry.source.clone() };
    let display_text: Vec<char> = display_text.chars().collect();
    let is_last_row = vr.end_col >= display_text.len();
    let align = row_align(app.text_align, fenced || table, is_last_row);
    let row_width = lay.margin_left + lay.measure - left - hang;
    let tab = cfg.editor.tab_width;
    let row_chars = &display_text[vr.start_col.min(display_text.len())..vr.end_col.min(display_text.len())];
    let at = row_phase(&display_text, vr.start_col, vr.end_col, tab);
    // The click's cell within the row, before any `text_align` offset.
    let click_x = match align {
        TextAlign::Left => raw_click_x,
        TextAlign::Center | TextAlign::Right => {
            let row_text: String = row_chars.iter().collect();
            raw_click_x.saturating_sub(align::align_offset(align, text_width_from(&row_text, at, tab), row_width))
        }
        TextAlign::Justified => {
            let row_text: String = row_chars.iter().collect();
            let gaps = align::justify_gaps(&row_text, at, row_width, tab);
            align::unstretch_col(&gaps, raw_click_x, row_chars, at, tab)
        }
    };
    // Cells to chars: every cell of a tab or a wide glyph is that char. Past
    // the end of a wrapped row is its last char, not the next row's first.
    let mut display_col = vr.start_col + char_at_cell(row_chars, click_x as usize, at, tab);
    if !is_last_row && display_col >= vr.end_col {
        display_col = vr.end_col.saturating_sub(1).max(vr.start_col);
    }

    Some((Cursor::new(line, source_col(&cache, line, display_col, tab)), None))
}

/// A centered floating input for `:` commands — the spotlight box. Drawn last,
/// over a `Clear`ed rect, owning no source↔screen mapping, so it never touches
/// the concealment machinery.
fn render_command_box(
    frame: &mut Frame,
    app: &App,
    title: &str,
    prompt: &str,
    buf: &str,
    area: Rect,
) {
    let theme = &app.theme;

    // Wide enough for what it has to say. A `:` box is 60 columns; a prompt
    // asking "delete notes/ and 12 entries? (y/N)" needs its own question to
    // fit, or the thing being deleted scrolls out of view.
    let wanted = 60.max(display_width(prompt) + display_width(buf) + 4);
    let width = wanted.min(area.width.saturating_sub(4)).max(20);
    let height = 3u16;
    let x = area.x + area.width.saturating_sub(width) / 2;
    // Upper third — spotlight placement, clear of the text the user was editing.
    let y = area.y + (area.height / 3).min(area.height.saturating_sub(height));
    let rect = Rect { x, y, width, height };
    app.overlay.set(Some(rect));

    let accent = spotlight_accent(app);
    let block = spotlight_block(app, accent, title);
    let inner = block.inner(rect);

    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);

    // A prompt can name a path, and a search can be pasted from the document,
    // separators and all; both are placed by `display_width` below.
    let mut spans = screen_spans(prompt, Style::default().fg(accent.to_ratatui()));
    spans.extend(screen_spans(
        buf,
        Style::default()
            .fg(theme.text.to_ratatui())
            .add_modifier(Modifier::BOLD),
    ));
    let line = Line::from(spans);
    frame.render_widget(Paragraph::new(line), inner);

    // Caret after the typed text, clamped inside the box. Measured from the
    // prompt's own width — it is one cell for `:` and a whole question for a
    // tree prompt.
    let cx = (inner.x + display_width(prompt) + display_width(buf))
        .min(inner.x + inner.width.saturating_sub(1));
    frame.set_cursor_position(Position::new(cx, inner.y));
}

/// What a tree prompt asks, in words. The path is shown RELATIVE to the tree
/// root — an absolute path in a 60-column box is mostly directories the reader
/// already knows they are in.
fn prompt_label(app: &App, p: &Prompt) -> String {
    let shown = |path: &std::path::Path| {
        app.tree
            .as_ref()
            .map(|t| t.relative(path))
            .unwrap_or_else(|| path.display().to_string())
    };
    match &p.kind {
        PromptKind::Create => format!("{}/", shown(&p.target)),
        PromptKind::Rename => "name: ".to_string(),
        PromptKind::Move => "to: ".to_string(),
        PromptKind::Export { format, justify } => {
            let mode = if *justify { " (justified)" } else { "" };
            format!("{}{mode} to: ", format.name())
        }
        PromptKind::Delete { entries } => {
            let what = shown(&p.target);
            // The count is the point: `d` on a directory row takes everything
            // under it, and the number is the only warning of that.
            if *entries > 1 {
                format!("delete {what} and {} entries inside? (y/N) ", entries - 1)
            } else {
                format!("delete {what}? (y/N) ")
            }
        }
    }
}

/// A spotlight box is the focus while it's open, so it renders bright — an
/// accent border and title against the dimmed buffer behind it — turning to the
/// error color when a flash is up.
fn spotlight_accent(app: &App) -> ThemeColor {
    match app.flash.as_ref().map(|f| &f.kind) {
        Some(FlashKind::Error) => app.theme.error,
        _ => app.theme.link,
    }
}

fn spotlight_block<'a>(app: &App, accent: ThemeColor, title: &'a str) -> Block<'a> {
    let bold_accent = Style::default()
        .fg(accent.to_ratatui())
        .add_modifier(Modifier::BOLD);
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(bold_accent)
        .style(Style::default().bg(app.theme.background.to_ratatui()))
        .title(Span::styled(title, bold_accent))
}

/// The fuzzy finder overlay (`<leader>ff`): the spotlight box with the query on
/// its first row and the matching paths listed under it, matched characters
/// picked out in the accent color. Like the command box it is drawn last over a
/// `Clear`ed rect and owns no source↔screen mapping.
fn render_finder(frame: &mut Frame, app: &App, finder: &Finder, area: Rect) {
    let theme = &app.theme;
    let accent = spotlight_accent(app);
    let width = 60u16.min(area.width.saturating_sub(4)).max(20);
    let inner_w = width.saturating_sub(2) as usize;

    // --- query row: `> typed`, with the match count right-aligned ---
    let typed = format!("> {}", finder.query);
    let count = format!(
        "{}/{}{}",
        finder.matches.len(),
        finder.file_count(),
        if finder.truncated { "+" } else { "" }
    );
    // Cells, as the caret below measures them, so a wide or stand-in char in
    // the query does not push the count off the row.
    let gap = inner_w
        .saturating_sub(display_width(&typed) as usize + display_width(&count) as usize);
    let mut query = vec![Span::styled("> ", Style::default().fg(accent.to_ratatui()))];
    query.extend(screen_spans(
        &finder.query,
        Style::default()
            .fg(theme.text.to_ratatui())
            .add_modifier(Modifier::BOLD),
    ));
    query.push(Span::raw(" ".repeat(gap)));
    query.push(Span::styled(
        count,
        Style::default()
            .fg(theme.text_dim.to_ratatui())
            .add_modifier(Modifier::DIM),
    ));
    let mut lines = vec![Line::from(query)];

    // --- result rows, scrolled to keep the selection in view ---
    let len = finder.matches.len();
    let shown = len.min(VISIBLE_ROWS);
    let start = if len <= VISIBLE_ROWS {
        0
    } else {
        finder.selected.saturating_sub(VISIBLE_ROWS / 2).min(len - VISIBLE_ROWS)
    };
    for i in start..start + shown {
        let Some((rel, positions)) = finder.row(i) else {
            continue;
        };
        lines.push(result_line(app, rel, positions, i == finder.selected, inner_w));
    }
    if len == 0 {
        lines.push(Line::from(Span::styled(
            "  no matching files",
            Style::default()
                .fg(theme.text_dim.to_ratatui())
                .add_modifier(Modifier::DIM),
        )));
    }

    let height = (lines.len() as u16 + 2).min(area.height);
    let x = area.x + area.width.saturating_sub(width) / 2;
    // Upper third, like the command box — the results grow downward from there.
    let y = area.y + (area.height / 3).min(area.height.saturating_sub(height));
    let rect = Rect { x, y, width, height };
    app.overlay.set(Some(rect));

    let block = spotlight_block(app, accent, " find ");
    let inner = block.inner(rect);
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    frame.render_widget(Paragraph::new(lines), inner);

    let cx = (inner.x + 2 + display_width(&finder.query)).min(inner.x + inner.width.saturating_sub(1));
    frame.set_cursor_position(Position::new(cx, inner.y));
}

/// One result row: the path padded to the box width (so the selection's
/// background covers the whole row), with the query's matched characters in the
/// accent color. A path too long for the box loses its HEAD, not its tail —
/// the file name is the part you are reading.
fn result_line<'a>(
    app: &App,
    rel: &str,
    positions: &[usize],
    selected: bool,
    width: usize,
) -> Line<'a> {
    let theme = &app.theme;
    let accent = spotlight_accent(app);

    let base = if selected {
        theme.selected(Style::default().fg(theme.text.to_ratatui()))
    } else {
        Style::default().fg(theme.text_dim.to_ratatui())
    };
    // On a selected row that has its own foreground, the matched characters
    // keep it and are told by their weight.
    let keep = selected && theme.selection_fg != ThemeColor::None;
    let tint = |s: Style, c: ThemeColor| if keep { s } else { s.fg(c.to_ratatui()) };
    let hit = tint(base, accent).add_modifier(Modifier::BOLD);

    // Marker, then the same file-type icon the tree draws — read from the FILE
    // NAME, not the whole relative path, or a dotted directory would decide it.
    let mut spans = vec![Span::styled(if selected { "▸ " } else { "  " }, base)];
    let mut lead = 2;
    if app.config.glyphs.nerd_fonts {
        let name = rel.rsplit_once('/').map(|(_, n)| n).unwrap_or(rel);
        let (glyph, kind) = crate::tree::file_icon(name);
        spans.push(Span::styled(
            format!("{glyph} "),
            tint(base, icon_color(theme, kind)),
        ));
        lead += 2;
    }

    // The path fills what is left; too long, and it loses its head, not the
    // file name at the end.
    let avail = width.saturating_sub(lead);
    let chars: Vec<char> = rel.chars().collect();
    let (skipped, elided) = if chars.len() > avail && avail > 1 {
        (chars.len() - (avail - 1), true)
    } else {
        (0, false)
    };
    if elided {
        spans.push(Span::styled("…", base));
    }
    for (i, c) in chars.iter().enumerate().skip(skipped) {
        let style = if positions.contains(&i) { hit } else { base };
        match stand_in(*c) {
            Some(g) => spans.push(Span::styled(g.to_string(), style.add_modifier(Modifier::DIM))),
            None => spans.push(Span::styled(c.to_string(), style)),
        }
    }
    let drawn = lead + usize::from(elided) + (chars.len() - skipped);
    spans.push(Span::styled(" ".repeat(width.saturating_sub(drawn)), base));
    Line::from(spans)
}

/// The theme color a file-type icon wears. Shared by the tree and the finder so
/// one file reads the same in both.
fn icon_color(theme: &crate::render::theme::Theme, kind: IconKind) -> ThemeColor {
    match kind {
        IconKind::Prose => theme.headings[0],
        IconKind::Code => theme.code,
        IconKind::Data => theme.tag,
        IconKind::Media => theme.wiki_link,
        IconKind::Plain => theme.text_dim,
    }
}


/// One source line's rendered form: the display string plus styled spans over
/// it. For an active or conceal-disabled line the text equals the source; for a
/// concealed line the markers are gone and the spans are re-indexed onto the
/// shorter string.
#[derive(PartialEq)]
struct DisplayLine {
    text: String,
    spans: Vec<StyledSpan>,
}

/// One line as a frame draws it, with its chars collected once: each of the
/// line's rows is a window into them. A long line under an overlay holds only
/// the window on screen (see [`display_line_of`]); its rows' columns are then
/// offset by `start`.
pub(crate) struct Shown {
    line: DisplayLine,
    chars: Vec<char>,
    /// The display column `chars[0]` stands at in the whole line.
    start: usize,
    /// The whole line's display length, in chars: what tells its last row.
    len: usize,
    /// The line cell, modulo the tab width, that `chars[0]` starts at, when
    /// the window has a tab and starts past the line's start; 0 otherwise.
    phase: usize,
    charge: Option<ShownCharge>,
}

impl Shown {
    fn new(line: DisplayLine) -> Self {
        let chars: Vec<_> = line.text.chars().collect();
        let len = chars.len();
        Self { line, chars, start: 0, len, phase: 0, charge: None }
    }

    /// [`row_phase`] for the row `start..end` of `chars`, counted from the
    /// line's first cell rather than the window's: equal to the whole line's
    /// modulo the tab width, which is all a tab stop reads.
    fn row_phase(&self, start: usize, end: usize, tab: usize) -> usize {
        if self.phase == 0 {
            return row_phase(&self.chars, start, end, tab);
        }
        let end = end.min(self.chars.len());
        if self.chars[start.min(end)..end].contains(&'\t') {
            super::layout::cells_from(&self.chars[..start.min(end)], self.phase, tab) + self.phase
        } else {
            0
        }
    }
}

/// The heap allocations retained by one form. Shared forms hold one charge,
/// released when the last reference goes away, including on entry rebuilds.
struct ShownCharge {
    used: Rc<Cell<usize>>,
    bytes: usize,
}

impl Drop for ShownCharge {
    fn drop(&mut self) {
        self.used.set(self.used.get() - self.bytes);
    }
}

/// A long line's [`Shown`] forms with no overlay on them, raw and concealed,
/// kept on its [`LineEntry`](crate::render::cache::LineEntry) so that a frame
/// that draws it as the last one did does not conceal the whole line again.
/// Each is made by the first frame that needs it. Nothing it is made from (the
/// entry's source, styled spans and conceal map) changes while the entry
/// lives, and a rebuilt entry starts with an empty memo.
#[derive(Default)]
pub(crate) struct ShownMemo {
    raw: OnceCell<Rc<Shown>>,
    concealed: OnceCell<Rc<Shown>>,
    tab_phases: OnceCell<Box<TabPhases>>,
}

#[derive(Default)]
struct TabPhases {
    raw: OnceCell<Vec<usize>>,
    concealed: OnceCell<Vec<usize>>,
}

impl ShownMemo {
    // A row with tabs needs the cell phase from the start of the line.
    // Keep sparse checkpoints only for forms that show tabs mid-line. The
    // entry is rebuilt if the tab width changes.
    fn phase_at(&self, entry: &super::cache::LineEntry, concealed: bool, start: usize, tab: usize) -> usize {
        let phases = self.tab_phases.get_or_init(Box::default);
        let (shown, phases) = if concealed {
            (&self.concealed, &phases.concealed)
        } else {
            (&self.raw, &phases.raw)
        };
        phases.get_or_init(|| {
            let checkpoints = |chars: &mut dyn Iterator<Item = char>| {
                let mut phase = 0;
                chars.enumerate().filter_map(|(i, ch)| {
                    let before = phase;
                    phase = (phase + super::layout::cell_width_at(ch, phase, tab)) % tab.max(1);
                    (i % PHASE_STEP == 0).then_some(before)
                }).collect()
            };
            if let Some(shown) = shown.get() {
                checkpoints(&mut shown.chars.iter().copied())
            } else if concealed {
                checkpoints(&mut entry.cmap.display_text(&entry.source).chars())
            } else {
                checkpoints(&mut entry.source.chars())
            }
        })[start / PHASE_STEP]
    }

    fn get_or_make(&self, concealed: bool, used: &Rc<Cell<usize>>, make: impl FnOnce() -> DisplayLine) -> Rc<Shown> {
        let (slot, other) = if concealed { (&self.concealed, &self.raw) } else { (&self.raw, &self.concealed) };
        if let Some(shown) = slot.get() {
            return shown.clone();
        }
        let line = make();
        if let Some(same) = other.get().filter(|other| other.line == line) {
            let _ = slot.set(same.clone());
            return same.clone();
        }
        let mut shown = Shown::new(line);
        let bytes = shown.line.text.capacity()
            + shown.line.spans.capacity() * size_of::<StyledSpan>()
            + shown.chars.capacity() * size_of::<char>()
            + size_of::<Shown>() + 2 * size_of::<usize>();
        if bytes <= SHOWN_BUDGET - used.get() {
            used.set(used.get() + bytes);
            shown.charge = Some(ShownCharge { used: used.clone(), bytes });
            let shown = Rc::new(shown);
            let _ = slot.set(shown.clone());
            return shown;
        }
        Rc::new(shown)
    }
}

/// A document can keep 32 MiB of shown forms. That leaves room for both
/// forms of the huge-paragraph benchmark while bounding the extra memory
/// as more long lines scroll into view.
const SHOWN_BUDGET: usize = 32 * 1024 * 1024;

/// The shortest line, in bytes, whose [`ShownMemo`] is filled: a shorter one
/// is drawn in microseconds, and keeping its forms would only cost memory.
const MEMO_BYTES: usize = 16 * 1024;
/// How many display chars apart [`ShownMemo`] keeps a line's tab phase, and
/// so where a windowed [`Shown`] may start.
const PHASE_STEP: usize = 256;

#[cfg(test)]
thread_local! {
    static FULL_OVERLAY: Cell<bool> = const { Cell::new(false) };
}

/// Turn one cached line into its display form for THIS frame: the parse comes
/// from the cache, and everything frame-local — focus dim, the command-box dim,
/// search matches, the Visual selection — is overlaid on a copy of it.
///
/// The overlays are applied in SOURCE coordinates, before concealment remaps
/// them, which is what lets a search match inside `**bold**` land on the right
/// display column with no coordinate arithmetic here.
///
/// With no overlay on the line, a long one's form comes from its
/// [`ShownMemo`]. With one, a long line is overlaid and concealed only over
/// the display columns `visible` names (the line's rows on screen), widened
/// back to a [`PHASE_STEP`] boundary: the returned [`Shown`] then holds that
/// window, starting at display column [`Shown::start`]. The window is the
/// same chars and styles the whole line's form holds there, so the frame is
/// the same; only its cost follows the rows on screen rather than the line.
fn display_line_of(
    app: &App,
    doc: &crate::app::BufferState,
    cache: &RenderCache,
    line: usize,
    focused: bool,
    visible: impl FnOnce() -> Range<usize>,
) -> Rc<Shown> {
    // Overlays that follow the CURSOR (focus dim, the Visual selection) apply
    // only in the focused pane; ones that follow the TEXT (search matches)
    // apply wherever that text is shown. `doc` is what tells the two apart when
    // the same document is open in several panes.
    let Some(entry) = cache.entry(line) else {
        return Rc::new(Shown::new(DisplayLine { text: String::new(), spans: Vec::new() }));
    };
    let source = &entry.source;
    // Raw 1:1 when the line is active, when the user turned concealment off, or
    // for non-Markdown buffers — the active-line invariant (`render::conceal`)
    // plus its escape hatch.
    // The cache settled that when it built this frame's row index.
    let concealed = cache.is_concealed(line);
    let focus = app.focus_region.as_ref().filter(|_| focused);
    // While a spotlight box is open — command, search, or the finder — the
    // whole buffer behind it is dimmed so the box reads as the focus of
    // attention.
    let spotlight = matches!(app.mode, Mode::Command(_) | Mode::Search { .. }) || app.finder.is_some();
    let substitute = if focused { app.substitute_highlight(line) } else { None };
    let selecting = focused && !concealed && matches!(app.mode, Mode::Visual | Mode::VisualLine);
    let other_overlay = focus.is_some() || spotlight || substitute.is_some() || selecting;
    // A long line under any overlay is drawn over its visible window only:
    // overlaying and concealing all of it took ~3.7 ms a frame at 200 KB and
    // ~50 ms at 1.18M chars. Tests can force the whole-line path, to compare.
    let windowed = source.len() >= MEMO_BYTES && (app.search.is_some() || other_overlay);
    #[cfg(test)]
    let windowed = windowed && !FULL_OVERLAY.with(Cell::get);

    // Every overlay, in SOURCE coordinates so concealment's remap carries it
    // through. `len` is the line's whole length in chars; `styled` may cover
    // only a window of it, and an overlay only splits the spans it is given.
    let paint_overlays = |styled: &mut Vec<StyledSpan>, len, matches: &[Range<usize>]| {
        // Focus mode dims everything outside the current paragraph/sentence,
        // on active and concealed lines alike.
        if let Some(region) = focus {
            apply_focus_dim(styled, len, region, line);
        }
        if spotlight {
            overlay_dim(styled, 0..len);
        }
        // All of a line's search matches are painted in one pass: one pass
        // per match rebuilt the line's spans thousands of times on a long line.
        let theme = &app.theme;
        overlay_all(styled, matches, |style| paint(style, theme.search_match, theme.search_match_fg));
        if let Some(range) = substitute.clone() {
            overlay(styled, range, |style| paint(style, theme.selection, theme.selection_fg));
        }
        // A Visual selection paints its background over the raw text.
        if selecting {
            if let Some((s, e)) = selection_cols(app, line, len) {
                overlay(styled, s..e, |style| paint(style, theme.selection, theme.selection_fg));
            }
        }
    };

    let plain = || {
        if concealed {
            let (text, spans) = entry.cmap.render(source, &entry.styled);
            DisplayLine { text, spans }
        } else {
            DisplayLine { text: source.clone(), spans: entry.styled.clone() }
        }
    };
    let memo = || entry.shown.get_or_make(concealed, &cache.shown_bytes, plain);

    if windowed {
        let len = doc.buffer.line_len(line);
        let display_len = if concealed { entry.cmap.display_len(len) } else { len };
        let visible = visible();
        // Started on a phase checkpoint, so a tab in the window finds its stop
        // without measuring the line before it.
        let start = visible.start.min(display_len) / PHASE_STEP * PHASE_STEP;
        let window = start..visible.end.min(display_len);
        // The extra prefix is used only for tab phase. Concealment can also
        // leave gaps between the source columns that contribute visible styles.
        let match_window = visible.start.min(display_len)..window.end;
        let (has_matches, matches) = if concealed {
            app.search_highlights_in(doc, line, source, entry.cmap.source_ranges(match_window))
        } else {
            app.search_highlights_in(doc, line, source, std::iter::once(match_window))
        };
        if !other_overlay && matches.is_empty() {
            if !has_matches {
                return memo();
            }
            // Off-screen matches can share an existing plain form too.
            let kept = if concealed { &entry.shown.concealed } else { &entry.shown.raw };
            if let Some(shown) = kept.get() {
                return Rc::clone(shown);
            }
        }
        let styles_in = |cols: Range<usize>| {
            let first = entry.styled.partition_point(|sp| sp.range.end <= cols.start);
            entry.styled[first..].iter().take_while(move |sp| sp.range.start < cols.end)
                .map(move |sp| StyledSpan {
                    range: sp.range.start.max(cols.start)..sp.range.end.min(cols.end),
                    style: sp.style,
                })
        };
        let mut styled: Vec<_> = if concealed {
            entry.cmap.source_ranges(window.clone()).flat_map(styles_in).collect()
        } else {
            styles_in(window.clone()).collect()
        };
        paint_overlays(&mut styled, len, &matches);
        // The rope, not `source`: it finds a char column without walking the
        // line up to it.
        let rope = doc.buffer.rope.line(line);
        let (text, spans) = if concealed {
            entry.cmap.render_window(rope, &styled, window)
        } else {
            for span in &mut styled {
                span.range = span.range.start - start..span.range.end - start;
            }
            (rope.slice(window).to_string(), styled)
        };
        let mut shown = Shown::new(DisplayLine { text, spans });
        shown.start = start;
        shown.len = display_len;
        if start > 0 && shown.chars.contains(&'\t') {
            shown.phase = entry.shown.phase_at(entry, concealed, start, app.config.editor.tab_width);
        }
        return Rc::new(shown);
    }

    let (_, matches) = app.search_highlights_in(doc, line, source, std::iter::once(0..usize::MAX));
    if !other_overlay && matches.is_empty() {
        return if source.len() >= MEMO_BYTES { memo() } else { Rc::new(Shown::new(plain())) };
    }
    let mut styled = entry.styled.clone();
    paint_overlays(&mut styled, source.chars().count(), &matches);
    let shown = if concealed {
        let (text, spans) = entry.cmap.render(source, &styled);
        DisplayLine { text, spans }
    } else {
        DisplayLine { text: source.clone(), spans: styled }
    };
    Rc::new(Shown::new(shown))
}

/// The selected char columns on `line`, if a Visual selection covers it.
/// VisualLine selects the whole line; Visual is inclusive of the cursor char.
fn selection_cols(app: &App, line: usize, len: usize) -> Option<(usize, usize)> {
    if !matches!(app.mode, Mode::Visual | Mode::VisualLine) {
        return None;
    }
    let anchor = app.anchor?;
    let cursor = app.buffer.cursor;
    let (lo, hi) = if (anchor.line, anchor.col) <= (cursor.line, cursor.col) {
        (anchor, cursor)
    } else {
        (cursor, anchor)
    };
    if line < lo.line || line > hi.line {
        return None;
    }
    if matches!(app.mode, Mode::VisualLine) {
        return Some((0, len));
    }
    let start = if line == lo.line { lo.col } else { 0 };
    let end = if line == hi.line { hi.col + 1 } else { len };
    Some((start.min(len), end.min(len)))
}

/// Whether a Visual selection takes `line`'s line break, drawn as one
/// selected cell after the line's text: every line of a `V` selection, and
/// in `v` every line but the last one it covers, that one too when an end
/// stands on its break (`v$`). Never the file's last line break in `v`,
/// which no charwise selection takes.
fn selects_line_break(app: &App, line: usize) -> bool {
    let Some(anchor) = app.anchor else { return false };
    let cursor = app.buffer.cursor;
    let (lo, hi) = if (anchor.line, anchor.col) <= (cursor.line, cursor.col) {
        (anchor, cursor)
    } else {
        (cursor, anchor)
    };
    if line < lo.line || line > hi.line {
        return false;
    }
    match app.mode {
        Mode::VisualLine => true,
        Mode::Visual => line < app.buffer.last_line() && (line < hi.line || hi.col >= app.buffer.line_len(line)),
        _ => false,
    }
}

/// An overlay's colours: its background, and its foreground unless that is
/// `None` (keep the glyph's own, as the authored truecolour theme does).
fn paint(style: &mut crate::render::theme::Style, bg: ThemeColor, fg: ThemeColor) {
    style.bg = bg;
    if fg != ThemeColor::None {
        style.fg = fg;
    }
}

/// De-emphasize `range` with the faint attribute, KEEPING its colors — so focus
/// mode dims a paragraph's intensity without flattening its syntax highlighting.
fn overlay_dim(spans: &mut Vec<StyledSpan>, range: std::ops::Range<usize>) {
    overlay(spans, range, |style| style.attrs.dim = true);
}

/// Apply a style tweak to the char columns in `range`, splitting spans at the
/// boundaries so the cover stays gap-free and non-overlapping.
fn overlay(
    spans: &mut Vec<StyledSpan>,
    range: std::ops::Range<usize>,
    tweak: impl Fn(&mut crate::render::theme::Style),
) {
    overlay_all(spans, std::slice::from_ref(&range), tweak);
}

/// `overlay` for many ranges at once, sorted and disjoint, in one pass over
/// the spans: both lists are in column order, so each range is met once, in
/// step with the span it starts in.
fn overlay_all(
    spans: &mut Vec<StyledSpan>,
    ranges: &[std::ops::Range<usize>],
    tweak: impl Fn(&mut crate::render::theme::Style),
) {
    debug_assert!(ranges.windows(2).all(|w| w[0].end <= w[1].start), "ranges out of order");
    if ranges.iter().all(|r| r.is_empty()) {
        return;
    }
    let mut out = Vec::with_capacity(spans.len() + 2 * ranges.len());
    let mut next = 0usize;
    for sp in spans.drain(..) {
        let (mut s, e) = (sp.range.start, sp.range.end);
        // A range that ended before this span cannot touch any later span,
        // and an empty one touches none.
        while next < ranges.len() && (ranges[next].end <= s || ranges[next].is_empty()) {
            next += 1;
        }
        if s >= e || ranges.get(next).is_none_or(|r| r.start >= e) {
            out.push(sp);
            continue;
        }
        while s < e {
            while ranges.get(next).is_some_and(|r| r.is_empty()) {
                next += 1;
            }
            match ranges.get(next) {
                Some(r) if r.start < e => {
                    let a = r.start.max(s);
                    let b = r.end.min(e);
                    if s < a {
                        out.push(StyledSpan { range: s..a, style: sp.style });
                    }
                    let mut mid = sp.style;
                    tweak(&mut mid);
                    out.push(StyledSpan { range: a..b, style: mid });
                    s = b;
                    // A range running on past this span is still needed by
                    // the next one.
                    if r.end <= e {
                        next += 1;
                    }
                }
                _ => {
                    out.push(StyledSpan { range: s..e, style: sp.style });
                    s = e;
                }
            }
        }
    }
    *spans = out;
}

/// Faintly de-emphasize the source columns of `line` that fall outside the
/// focus region, keeping their colors.
fn apply_focus_dim(spans: &mut Vec<StyledSpan>, len: usize, region: &FocusRegion, line: usize) {
    if line < region.start.line || line > region.end.line {
        overlay_dim(spans, 0..len);
        return;
    }
    let keep_start = if line == region.start.line { region.start.col.min(len) } else { 0 };
    let keep_end = if line == region.end.line { region.end.col.min(len) } else { len };
    // Both sides in one pass; an empty side is skipped by `overlay_all`.
    let sides = [0..keep_start, keep_end.max(keep_start)..len];
    overlay_all(spans, &sides, |style| style.attrs.dim = true);
}

/// The alignment a row actually draws with: `Left` when it is not eligible —
/// a fenced code line (its columns are code) or a table row (its `|`s are the
/// author's own layout, already left as `no_wrap`) — or when `Justified`
/// would apply to a paragraph's own LAST row, which stays ragged by
/// definition. That last exception is the one thing that turns "stretch
/// every line" into "justified".
fn row_align(align: TextAlign, ineligible: bool, is_last_row: bool) -> TextAlign {
    if ineligible || (align == TextAlign::Justified && is_last_row) {
        return TextAlign::Left;
    }
    align
}

/// Insert the extra spaces `align::justify_gaps` computed, splitting a span at
/// each gap so the inserted padding carries no style of its own — the words
/// on either side keep exactly the style they already had.
fn stretch_spans(spans: Vec<Span<'static>>, gaps: &[(usize, u16)]) -> Vec<Span<'static>> {
    let mut out = Vec::with_capacity(spans.len() + gaps.len());
    let mut idx = 0usize;
    let mut next_gap = 0usize;
    for span in spans {
        let mut buf = String::new();
        for ch in span.content.chars() {
            buf.push(ch);
            idx += 1;
            if next_gap < gaps.len() && idx == gaps[next_gap].0 + 1 {
                out.push(Span::styled(std::mem::take(&mut buf), span.style));
                out.push(Span::raw(" ".repeat(gaps[next_gap].1 as usize)));
                next_gap += 1;
            }
        }
        if !buf.is_empty() {
            out.push(Span::styled(buf, span.style));
        }
    }
    out
}

/// Clip a line's styled spans to one visual row's char window and lower them to
/// ratatui spans, pulling display text from the line's chars. Spans arrive
/// ordered, gap-free, and non-overlapping, so the clip preserves those
/// properties.
///
/// The ordering is also what keeps a row cheap: the first span the row needs
/// is found by binary search and the walk stops past the row's end, so a long
/// line's later rows do not rescan the spans of the rows above them.
///
/// A char with a `stand_in` is split out into its own span and drawn as that
/// stand-in, dimmed, so the reader sees something is there without taking it
/// for text. It stays one char for one, so the cells still line up with the
/// columns the caret, a click and `stretch_spans` count.
/// What a closed fold's line ends with: how many lines it hides.
pub fn fold_label(hidden: usize) -> String {
    match hidden {
        1 => " … 1 line".to_string(),
        n => format!(" … {n} lines"),
    }
}

fn window_spans(chars: &[char], styled: &[StyledSpan], start: usize, end: usize) -> Vec<Span<'static>> {
    let end = end.min(chars.len());
    let first = styled.partition_point(|sp| sp.range.end <= start);
    let mut out = Vec::new();
    for sp in styled[first..].iter().take_while(|sp| sp.range.start < end) {
        let s = sp.range.start.max(start);
        let e = sp.range.end.min(end);
        if s >= e {
            continue;
        }
        let style = sp.style.to_ratatui();
        let mut run = s;
        for (at, c) in (s..e).zip(&chars[s..e]) {
            if let Some(g) = stand_in(*c) {
                if run < at {
                    out.push(Span::styled(chars[run..at].iter().collect::<String>(), style));
                }
                out.push(Span::styled(g.to_string(), style.add_modifier(Modifier::DIM)));
                run = at + 1;
            }
        }
        if run < e {
            out.push(Span::styled(chars[run..e].iter().collect::<String>(), style));
        }
    }
    out
}

/// Each tab in `spans` drawn as the blank cells to its stop
/// (`layout::cell_width_at`), in its span's style: a selected tab is a
/// selected run of cells, and one in a code block wears the slab. `row` is
/// the row's chars as drawn, starting at line cell `at` (a [`row_phase`]):
/// the spans' tabs are its tabs, in order. Called on a row's finished spans,
/// after `stretch_spans`, which counts one char per char and whose spaces
/// move a tab on screen but not its stop.
fn tabs_as_spaces(mut spans: Vec<Span<'static>>, row: &[char], at: usize, tab: usize) -> Vec<Span<'static>> {
    if !row.contains(&'\t') {
        return spans;
    }
    let mut w = 0;
    let mut widths = row.iter().filter_map(|&c| {
        let cw = crate::render::layout::cell_width_at(c, at + w, tab);
        w += cw;
        (c == '\t').then_some(cw)
    });
    for sp in &mut spans {
        if !sp.content.contains('\t') {
            continue;
        }
        let mut out = String::with_capacity(sp.content.len());
        for c in sp.content.chars() {
            if c == '\t' {
                out.extend(std::iter::repeat_n(' ', widths.next().unwrap_or(tab.max(1))));
            } else {
                out.push(c);
            }
        }
        sp.content = out.into();
    }
    spans
}

/// The line cell the row `start..end` of `chars` starts at, as far as its
/// tabs' stops care ([`phase`]); 0 for a row with no tab, which needs none,
/// so a long line without tabs is not walked again for every row.
fn row_phase(chars: &[char], start: usize, end: usize, tab: usize) -> usize {
    let end = end.min(chars.len());
    if chars[start.min(end)..end].contains(&'\t') {
        phase(chars, start, tab)
    } else {
        0
    }
}

/// `text` in one `style`, with each `stand_in` char split out and drawn as
/// that stand-in, dimmed, the way `window_spans` draws one in the document.
/// For the chrome that shows document text or file names: the status line,
/// embed labels, the diff view, the prompts, the tree.
fn screen_spans(text: &str, style: Style) -> Vec<Span<'static>> {
    let mut out = Vec::new();
    let mut run = 0;
    for (at, c) in text.char_indices() {
        if let Some(g) = stand_in(c) {
            if run < at {
                out.push(Span::styled(text[run..at].to_string(), style));
            }
            out.push(Span::styled(g.to_string(), style.add_modifier(Modifier::DIM)));
            run = at + c.len_utf8();
        }
    }
    if run < text.len() || out.is_empty() {
        out.push(Span::styled(text[run..].to_string(), style));
    }
    out
}

/// The status line is hidden by default and appears only transiently — after a
/// save, a mode change, or an error — then fades. Command entry has its own
/// spotlight box (`render_command_box`), so it is not echoed here.
fn status_text(app: &App) -> Option<String> {
    if matches!(app.mode, Mode::Command(_) | Mode::Search { .. }) || app.finder.is_some() {
        return None;
    }

    let flash = app.flash.as_ref()?;
    if let Some(text) = flash.text.as_ref() {
        return Some(text.clone());
    }

    let mut parts: Vec<String> = Vec::new();
    for item in &app.config.status.show {
        match item.as_str() {
            // The conflict marker rides on the FILENAME rather than being its
            // own `[status] show` item: it is a fact about this file, and it
            // must not be switchable off by a preference about the modified
            // dot. `elide` in `render` still bounds the whole line.
            "file" => {
                let mut name = app.buffer.display_name();
                let marker = &app.config.glyphs.conflict;
                if app.buffer.conflict && !marker.is_empty() {
                    name.push(' ');
                    name.push_str(marker);
                }
                parts.push(name);
            }
            "modified" if app.buffer.modified => parts.push(app.config.glyphs.modified.clone()),
            "position" => parts.push(format!(
                "{}:{}",
                app.buffer.cursor.line + 1,
                app.buffer.cursor.col + 1
            )),
            "words" => parts.push(format!("{} words", app.buffer.word_count())),
            _ => {}
        }
    }

    if parts.is_empty() {
        None
    } else {
        Some(parts.join("  ·  "))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::App;
    use crate::config::Config;
    use crate::render::markdown::block::BlockCache;
    use crate::render::theme::Color;
    use crate::test_support;
    use crate::text::cursor::Cursor;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    #[test]
    fn placement_is_idempotent() {
        let mut seed = 231u64;
        let mut pick = |limit| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            (seed >> 32) as usize % limit
        };
        for doc in 0..24 {
            let mut text = String::new();
            for _ in 0..10 + pick(50) {
                match pick(5) {
                    0 => text.push_str("\n$$\n\\frac{a}{b}\n$$\n\n"),
                    1 => text.push_str(&"x".repeat(1 + pick(600))),
                    _ => text.push_str("line"),
                }
                text.push('\n');
            }
            let mut app = test_support::app_with(&text);
            app.refresh_blocks();
            let mut cache = app.cache.borrow_mut();
            cache.sync(&app, 20 + pick(60) as u16);
            let end = cache.line_rows(app.buffer.last_line()).1 + 1;
            for height in 1..=40 {
                for pad in (0..=25).chain([999]) {
                    let p = Placement { cache: &cache, height, end, pad };
                    let row = pick(end);
                    let context = p.context_top(p.span(row));
                    assert!((context..context + height).contains(&row));
                    for old in [0, pick(end), end - 1, context] {
                        let top = p.place(old, row);
                        assert_eq!(p.place(top, row), top, "{doc} {height} {pad} {row} {old}");
                        assert!((top..top + height).contains(&row));
                    }
                }
            }
        }
    }

    /// Highlighted matches are char columns, counted past multi-byte chars,
    /// left to right, each starting past the end of the one before.
    #[test]
    fn search_matches_are_char_columns() {
        let pattern = crate::text::pattern::Pattern::compile("a.", false, None).unwrap();
        assert_eq!(pattern.char_ranges("界 aa é aaa", None), vec![2..4, 7..9]);
    }

    /// Painting many ranges in one pass gives exactly the spans that painting
    /// them one at a time does: the same splits, the same styles.
    #[test]
    fn overlaying_all_ranges_at_once_matches_one_at_a_time() {
        use crate::render::theme::Style as S;
        // The one-range-per-pass overlay this replaced, kept as the reference.
        fn one(spans: &mut Vec<StyledSpan>, range: std::ops::Range<usize>) {
            if range.start >= range.end {
                return;
            }
            let mut out = Vec::new();
            for sp in spans.drain(..) {
                let (s, e) = (sp.range.start, sp.range.end);
                let (a, b) = (range.start.max(s), range.end.min(e));
                if a >= b {
                    out.push(sp);
                    continue;
                }
                if s < a {
                    out.push(StyledSpan { range: s..a, style: sp.style });
                }
                let mut mid = sp.style;
                mid.attrs.dim = true;
                out.push(StyledSpan { range: a..b, style: mid });
                if b < e {
                    out.push(StyledSpan { range: b..e, style: sp.style });
                }
            }
            *spans = out;
        }
        let spans: Vec<StyledSpan> = [0..3, 3..3, 3..4, 4..10, 10..12, 12..20]
            .into_iter()
            .enumerate()
            .map(|(i, range)| StyledSpan { range, style: S::fg(Color::Indexed(i as u8)) })
            .collect();
        let cases: [&[std::ops::Range<usize>]; 5] = [
            &[1..2, 2..5, 6..6, 8..15, 19..25],
            &[0..10, 10..20],
            &[3..4, 10..12],
            &[],
            &[25..30, 30..31],
        ];
        for ranges in cases {
            let mut want = spans.clone();
            for r in ranges {
                one(&mut want, r.clone());
            }
            let mut got = spans.clone();
            overlay_all(&mut got, ranges, |s| s.attrs.dim = true);
            assert_eq!(got, want, "{ranges:?}");
        }
    }

    /// A row's window holds exactly the parts of the spans inside it, however
    /// far into the line the row starts.
    #[test]
    fn window_spans_clip_each_row() {
        use crate::render::theme::Style as S;
        let chars: Vec<char> = "abcdefghijklmnop".chars().collect();
        let spans: Vec<StyledSpan> = [0..2, 2..2, 2..7, 7..16]
            .into_iter()
            .enumerate()
            .map(|(i, range)| StyledSpan { range, style: S::fg(Color::Indexed(i as u8)) })
            .collect();
        let texts = |start, end| -> Vec<String> {
            window_spans(&chars, &spans, start, end).into_iter().map(|s| s.content.into_owned()).collect()
        };
        assert_eq!(texts(0, 5), ["ab", "cde"]);
        assert_eq!(texts(5, 10), ["fg", "hij"]);
        assert_eq!(texts(7, 16), ["hijklmnop"]);
        assert_eq!(texts(14, 99), ["op"]);
        assert!(texts(16, 20).is_empty());
    }

    fn app_with(text: &str) -> App {
        let mut app = test_support::app_with(text);
        pin_theme(&mut app);
        app
    }

    /// Give the app the palette AS AUTHORED, instead of the one the developer's
    /// terminal happens to support.
    ///
    /// `App::new` builds its theme with `Theme::from_config`, which ends in
    /// `adapt(detect_depth())` — a read of `COLORTERM` and `TERM`. Several
    /// tests below assert that two roles render in DIFFERENT colors, and that
    /// is only true of the authored palette: downgraded to 16 colors, distinct
    /// RGB roles legitimately collapse onto the same slot, and `assert_ne!`
    /// fails with the two sides printing identically. A renderer test must test
    /// the renderer, not the terminal it is being run from.
    fn pin_theme(app: &mut App) {
        let theme = crate::render::theme::Theme::authored(&app.config.theme).unwrap();
        app.theme = theme;
    }

    fn render_to(app: &App, w: u16, h: u16) -> ratatui::buffer::Buffer {
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        terminal.draw(|f| render(f, app)).unwrap();
        terminal.backend().buffer().clone()
    }

    /// The caret sits on the char under the cursor, on a wrapped row of its
    /// line, whether that line is the last one drawn or lines follow it.
    #[test]
    fn the_caret_sits_on_the_cursor_char_in_a_wrapped_line() {
        let long: String = (0..60).map(|i| format!("w{i:02} ")).collect();
        for doc in [format!("intro\n{long}\nafter\n"), format!("intro\n{long}")] {
            let mut app = app_with(&doc);
            for col in [0, 41, 150, 237] {
                app.buffer.cursor = Cursor::new(1, col);
                let mut terminal = Terminal::new(TestBackend::new(60, 24)).unwrap();
                terminal.draw(|f| render(f, &app)).unwrap();
                let at = terminal.get_cursor_position().unwrap();
                let want = long.chars().nth(col).unwrap().to_string();
                let buf = terminal.backend().buffer();
                assert_eq!(buf[(at.x, at.y)].symbol(), want, "col {col} in {doc:?}");
            }
        }
    }

    /// The rows of a drawn frame, trimmed — what the reader actually sees.
    fn rows(buf: &ratatui::buffer::Buffer) -> Vec<String> {
        (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect()
    }

    /// Highlighting survives the whole draw path — the conceal render, the
    /// window into the row, the slab painted under it — and not just the cache.
    #[test]
    fn a_highlighted_fence_reaches_the_screen() {
        let app = app_with("```rust\nlet s = \"hi\";\n```\n");
        let buf = render_to(&app, 80, 12);

        let row = (0..buf.area.height)
            .find(|y| (0..buf.area.width).any(|x| buf[(x, *y)].symbol() == "l"))
            .expect("the body line is on screen");
        let colors: Vec<ratatui::style::Color> = (0..buf.area.width)
            .map(|x| &buf[(x, row)])
            .filter(|c| !c.symbol().trim().is_empty())
            .map(|c| c.fg)
            .collect();

        assert!(colors.contains(&app.theme.syntax_keyword.to_ratatui()), "`let` is a keyword");
        assert!(colors.contains(&app.theme.syntax_string.to_ratatui()), "`\"hi\"` is a string");
        // The slab runs the full measure regardless.
        let bg = app.theme.code_bg.to_ratatui();
        assert!((0..buf.area.width).filter(|x| buf[(*x, row)].bg == bg).count() >= 40);
    }

    /// Line spacing reaches the SCREEN: a blank row between the lines of a
    /// paragraph, and no second one after the blank line that separates two.
    #[test]
    fn line_spacing_draws_air_between_lines() {
        let mut app = app_with("alpha\nbravo\n\ncharlie\n");
        app.config.layout.line_spacing = 1;
        let drawn = rows(&render_to(&app, 60, 16));
        let row_of = |word: &str| drawn.iter().position(|r| r.trim() == word).expect(word);

        // One row of air inside the paragraph, two at the paragraph break — the
        // blank line's own row plus the spacing of the line above it. That is
        // the whole argument for suppressing spacing after a blank line: the
        // break stays bigger than the line gap without being twice it.
        assert_eq!(row_of("bravo") - row_of("alpha"), 2);
        assert_eq!(row_of("charlie") - row_of("bravo"), 3);
    }

    /// The whole flow paints without panicking and applies heading color.
    #[test]
    fn heading_line_gets_heading_style() {
        let app = app_with("# Title\n\nbody text\n");
        let buf = render_to(&app, 80, 12);

        let heading = app.theme.headings[0].to_ratatui();
        let painted_heading = buf.content().iter().any(|c| {
            c.symbol().chars().any(|ch| ch.is_alphabetic()) && c.fg == heading
        });
        assert!(painted_heading, "expected a heading-colored glyph on screen");
    }

    /// A `#` marker is dimmed, distinct from its heading body.
    #[test]
    fn heading_marker_is_dimmed() {
        let app = app_with("# Title\n");
        let buf = render_to(&app, 80, 6);
        let dim = Color::None; // marker fg is text_dim, never the terminal default
        let hash = buf
            .content()
            .iter()
            .find(|c| c.symbol() == "#")
            .expect("hash marker should be on screen");
        assert_eq!(hash.fg, app.theme.text_dim.to_ratatui());
        assert_ne!(hash.fg, dim.to_ratatui());
    }

    fn row_text(buf: &ratatui::buffer::Buffer, y: u16) -> String {
        (0..buf.area().width)
            .map(|x| buf[(x, y)].symbol().to_string())
            .collect::<String>()
            .trim_end()
            .to_string()
    }

    /// An ORDINAL is content, not markup — it is the one list marker
    /// concealment never hides, so dimming it the way a `-` is dimmed left a
    /// numbered list hard to read. It wears the bullet's color instead.
    #[test]
    fn an_ordinal_reads_as_loud_as_a_bullet() {
        // The cursor sits on line 0, so every list line below renders concealed.
        let mut app = app_with("intro\n\n- bulleted\n1. numbered\n2. second\n10. ten\n");

        let bullet = app.theme.list_bullet.to_ratatui();
        let dim = app.theme.text_dim.to_ratatui();
        let check = |buf: &ratatui::buffer::Buffer, ch: &str| {
            let pos = (0..buf.area().height)
                .flat_map(|y| (0..buf.area().width).map(move |x| (x, y)))
                .find(|p| buf[*p].symbol() == ch)
                .unwrap_or_else(|| panic!("{ch:?} should be on screen"));
            let cell = &buf[pos];
            assert_eq!(cell.fg, bullet, "{ch:?} should wear the bullet color");
            assert_ne!(cell.fg, dim, "{ch:?} should not be a dimmed marker");
            assert!(
                !cell.modifier.contains(Modifier::DIM),
                "{ch:?} should not carry the DIM attribute either"
            );
        };

        let buf = render_to(&app, 60, 24);
        for ch in ["1", "2", "0", "."] {
            check(&buf, ch);
        }
        // …and it matches the bullet it sits beside.
        assert_eq!(buf[(0..buf.area().height)
            .flat_map(|y| (0..buf.area().width).map(move |x| (x, y)))
            .find(|p| buf[*p].symbol() == "\u{2022}")
            .expect("a concealed bullet")]
            .fg, bullet);

        // The ACTIVE line renders raw, and the ordinal must hold up there too —
        // that is the line being edited, and the one the reader is looking at.
        app.buffer.cursor = Cursor::new(3, 0);
        app.active = crate::render::conceal::ActiveSet { start: 3, end: 3 };
        let buf = render_to(&app, 60, 24);
        for ch in ["1", "."] {
            check(&buf, ch);
        }
    }

    /// A scratch vault, and an app editing its composition file.
    fn composition(body: &str, frag: &str) -> (std::path::PathBuf, App) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static N: AtomicUsize = AtomicUsize::new(0);
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let n = N.fetch_add(1, Ordering::Relaxed);
        let d = std::env::temp_dir().join(format!("shoin-fx-{t}-{n}"));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("frag.md"), frag).unwrap();
        let note = d.join("note.md");
        std::fs::write(&note, body).unwrap();

        let mut app = App::new(Config::default(), Some(note), None).unwrap();
        pin_theme(&mut app);
        app.embed_mode = crate::transclude::Mode::Short;
        app.refresh_blocks();
        (d, app)
    }

    #[test]
    #[cfg(unix)]
    fn mermaid_diagnostics_use_the_error_color_on_the_page() {
        use crate::render::theme::ColorDepth;
        use std::time::{Duration, Instant};

        let fence = "```mermaid\ngraph TD\nA-->B\n```\n";
        let (dir, mut app) = composition(&format!("top\n\n{fence}\n![[frag]]\n"), fence);
        app.config.layout.measure = 100;
        app.config.transclude.border = true;
        app.config.markdown.mermaid_renderer = Some(dir.join("missing-renderer").display().to_string());

        let message = crate::render::mermaid::Failure::MissingExecutable.message();
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let buf = render_to(&app, 120, 24);
            if (0..24).filter(|&y| row_text(&buf, y).contains(message)).count() == 2 {
                break;
            }
            assert!(Instant::now() < deadline, "both Mermaid diagnostics should be visible");
            std::thread::sleep(Duration::from_millis(5));
            app.poll_mermaid();
        }

        for depth in [ColorDepth::TrueColor, ColorDepth::Indexed256, ColorDepth::Basic16] {
            pin_theme(&mut app);
            app.theme.adapt(depth);
            let bg = app.theme.background.to_ratatui();
            let fg = app.theme.error.to_ratatui();
            assert_ne!(fg, bg, "{depth:?}");
            let buf = render_to(&app, 120, 24);
            let mut count = 0;
            for y in 0..24 {
                let row = row_text(&buf, y);
                let Some(start) = row.find(message) else { continue };
                let x = display_width(&row[..start]);
                for col in x..x + display_width(message) {
                    assert_eq!((buf[(col, y)].fg, buf[(col, y)].bg), (fg, bg), "{depth:?}: {row}");
                }
                if count == 1 {
                    assert_eq!(buf[(x - 2, y)].symbol(), "│");
                    assert_eq!(buf[(x - 2, y)].fg, app.theme.text_dim.to_ratatui());
                }
                count += 1;
            }
            assert_eq!(count, 2, "{depth:?}");
            assert!((0..24).any(|y| row_text(&buf, y).contains("A-->B")), "the source stays visible");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_generated_nested_embed_error_uses_the_error_color() {
        let fragment = "> **Missing embed** in authored prose\n\n![[missing]]\n";
        let (dir, mut app) = composition("top\n\n![[frag]]\n", fragment);
        app.config.transclude.border = true;
        for mode in [crate::transclude::Mode::Rec, crate::transclude::Mode::Full] {
            app.embed_mode = mode;
            let buf = render_to(&app, 80, 24);
            for (text, is_error) in [("authored prose", false), ("no note called", true)] {
                let (y, x) = (0..24).find_map(|y| {
                    let row = row_text(&buf, y);
                    row.find(text).map(|i| (y, display_width(&row[..i])))
                }).unwrap();
                for col in x..x + display_width(text) {
                    assert_eq!(buf[(col, y)].fg == app.theme.error.to_ratatui(), is_error);
                }
            }
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_narrow_bordered_embed_keeps_the_wrapped_diagnostic_text() {
        let note = "top\n\n![[frag]]\n";
        let placeholder = "> **Missing embed** `![[missing]]` — no note called \"missing\"\n";
        let (dir, mut app) = composition(note, "![[missing]]\n");
        let (authored_dir, mut authored) = composition(note, placeholder);
        for preview in [&mut app, &mut authored] {
            preview.config.layout.measure = 8;
            preview.config.transclude.border = true;
            preview.embed_mode = crate::transclude::Mode::Rec;
        }

        // At measure 8 the body uses its minimum wrap width of 8, even
        // though the frame clips some cells. Match ordinary Markdown exactly.
        let generated = render_to(&app, 40, 24);
        let authored = render_to(&authored, 40, 24);
        assert_eq!(rows(&generated), rows(&authored));
        for (error, prose) in generated.content.iter().zip(&authored.content) {
            assert_eq!((error.bg, error.modifier), (prose.bg, prose.modifier));
        }

        // With room for the border and the same 8 body cells, the full
        // diagnostic fits across its wrapped rows.
        app.config.layout.measure = 12;
        let buf = render_to(&app, 40, 24);
        let rows = rows(&buf);
        let text: String = rows.iter()
            .filter_map(|row| row.split_once("│ ").map(|(_, body)| body))
            .flat_map(str::chars)
            .filter(|c| !c.is_whitespace() && *c != '│')
            .collect();
        assert_eq!(text, "▎Missingembed![[missing]]—nonotecalled\"missing\"", "{rows:?}");
        std::fs::remove_dir_all(dir).unwrap();
        std::fs::remove_dir_all(authored_dir).unwrap();
    }

    #[test]
    fn a_generated_nested_embed_error_keeps_its_bold_label() {
        let (dir, mut app) = composition("top\n\n![[frag]]\n", "![[missing]]\n");
        app.config.transclude.border = true;
        app.embed_mode = crate::transclude::Mode::Rec;
        app.theme.bold_attr = true;
        let buf = render_to(&app, 80, 24);
        std::fs::remove_dir_all(dir).unwrap();

        let label = "Missing embed";
        let y = (0..24).find(|&y| row_text(&buf, y).contains(label)).unwrap();
        let row = row_text(&buf, y);
        let x = display_width(&row[..row.find(label).unwrap()]);
        for col in x..x + display_width(label) {
            assert_eq!(buf[(col, y)].fg, app.theme.error.to_ratatui());
            assert!(buf[(col, y)].modifier.contains(Modifier::BOLD), "cell {col} of {label:?}");
        }
    }

    #[test]
    fn reloading_without_a_config_uses_the_status_error_color() {
        let mut app = app_with("top\n");
        app.run_command("reload");
        let buf = render_to(&app, 80, 24);
        let row = row_text(&buf, 23);
        let x = display_width(&row[..row.find("no config file to reload").unwrap()]);
        // The truecolor status bar uses ANSI red for errors.
        assert_eq!(buf[(x, 23)].fg, ratatui::style::Color::Red);
    }

    /// A scratch vault with a 400×400 PNG header, and an app editing a note
    /// that embeds it under `before` lines and over `after` lines.
    fn picture_note(before: usize, after: usize, proto: crate::image::Protocol) -> (std::path::PathBuf, App) {
        let mut png = vec![
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
            0x00, 0x1F, 0x15, 0xC4, 0x89,
        ];
        png[16..20].copy_from_slice(&400u32.to_be_bytes());
        png[20..24].copy_from_slice(&400u32.to_be_bytes());
        let mut body = String::new();
        for i in 0..before {
            body.push_str(&format!("before {i}\n"));
        }
        body.push_str("![[photo.png]]\n");
        for i in 0..after {
            body.push_str(&format!("after {i}\n"));
        }
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let d = std::env::temp_dir().join(format!("shoin-pic-{t}-{before}-{after}"));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("photo.png"), &png).unwrap();
        let note = d.join("note.md");
        std::fs::write(&note, body).unwrap();
        let mut app = App::new(Config::default(), Some(note), None).unwrap();
        pin_theme(&mut app);
        app.embed_mode = crate::transclude::Mode::Short;
        app.refresh_blocks();
        app.image_protocol = proto;
        (d, app)
    }

    fn placed(app: &App) -> Vec<crate::render::Placement> {
        app.images.borrow().clone()
    }

    #[test]
    fn frame_keeps_picture_payload_from_an_unfocused_document() {
        let (dir, mut app) = picture_note(1, 1, crate::image::Protocol::Kitty);
        let other = dir.join("other.md");
        std::fs::write(&other, "No picture here.\n").unwrap();
        app.split_pane_for_test(true);
        app.run_command(&format!("edit {}", other.display()));
        app.refresh_blocks();
        assert_ne!(app.current(), 0);

        render_to(&app, 120, 30);
        let places = placed(&app);
        assert_eq!(places.len(), 1);
        let payloads = app.image_payloads.borrow();
        let expected = std::fs::read(dir.join("photo.png")).unwrap();
        assert_eq!(payloads.get(&places[0].id).unwrap().as_ref(), expected);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A picture scrolled half off the TOP is placed at the text area's first
    /// row, with the rows above it counted; kitty draws that part, so its
    /// cells stay blank for it.
    #[test]
    fn a_picture_cut_off_at_the_top_is_placed_at_the_first_row() {
        let (d, mut app) = picture_note(0, 10, crate::image::Protocol::Kitty);
        app.buffer.cursor = Cursor::new(10, 0);
        // The active set is the App's to keep; nothing is revealed here.
        app.active = crate::render::conceal::ActiveSet::none();
        let buf = render_to(&app, 80, 24);
        let p = placed(&app);
        let screen: Vec<String> = (0..24).map(|y| row_text(&buf, y)).collect();
        assert_eq!(p.len(), 1, "{p:?}\n{}", screen.join("\n"));
        let p = p[0];
        assert!(p.skip > 0, "{p:?}");
        assert_eq!(p.shown, p.rows - p.skip, "the rest of it shows");
        assert_eq!(p.index, 0, "keyed by the picture's own row");
        assert!(!row_text(&buf, p.y).contains('\u{2502}'), "no outline under kitty");
        std::fs::remove_dir_all(&d).ok();
    }

    /// Off the BOTTOM: placed at its own first row, with only the rows above
    /// the bottom of the text area shown.
    #[test]
    fn a_picture_cut_off_at_the_bottom_shows_the_rows_that_fit() {
        let (d, app) = picture_note(15, 2, crate::image::Protocol::Kitty);
        let buf = render_to(&app, 80, 24);
        let p = placed(&app)[0];
        assert_eq!(p.skip, 0);
        assert!(p.shown > 0 && p.shown < p.rows, "{p:?}");
        assert!(p.y + p.shown <= buf.area().height);
        assert!(!p.whole());
        std::fs::remove_dir_all(&d).ok();
    }

    /// Taller than the text area: cut at both ends at once. Built by hand,
    /// because the caret is never inside a box, and a box cut at both ends
    /// leaves no row of the pane for it.
    #[test]
    fn a_picture_taller_than_the_screen_is_cut_at_both_ends() {
        use crate::transclude::preview::Picture;
        let picture = Picture { cols: 30, rows: 20, payload: [1].into(), id: 9 };
        let caption = "tall.png \u{b7} 300\u{d7}2000";
        let mut app = app_with("x\n");
        app.image_protocol = crate::image::Protocol::Kitty;
        // Text area rows 1..9; the box's row 5 is drawn on row 1, so five of
        // its rows are above the area and seven below it.
        let rect = Rect { x: 4, y: 1, width: 60, height: 1 };
        let row = picture_row(&app, &picture, 3, 0, 5, rect, (1, 9), 80, caption);
        let p = placed(&app);
        assert_eq!(
            p,
            [crate::render::Placement { x: 4, y: 1, cols: 30, rows: 20, skip: 5, shown: 8, line: 3, index: 0, id: 9 }]
        );
        assert!(row.label.is_none(), "kitty draws it: no outline");

        // The next row of the same box records nothing more.
        app.images.borrow_mut().clear();
        let _ = picture_row(&app, &picture, 3, 0, 6, Rect { y: 2, ..rect }, (1, 9), 80, caption);
        assert!(placed(&app).is_empty());

        // Under iTerm2 the first visible row carries the caption, mid-box.
        app.image_protocol = crate::image::Protocol::Iterm2;
        let row = picture_row(&app, &picture, 3, 0, 5, rect, (1, 9), 80, caption);
        assert_eq!(row.label.as_deref(), Some("tall.png \u{b7} 300\u{d7}2000"));
        assert_eq!(
            outline_row(30, row.edge, row.label.as_deref()),
            format!("\u{2502} tall.png \u{b7} 300\u{d7}2000 {}\u{2502}", " ".repeat(7)),
            "the caption, then the box's width in blanks",
        );
        // Cut off at the side as well: today's blank box, no caption.
        let row = picture_row(&app, &picture, 3, 0, 5, Rect { x: 60, ..rect }, (1, 9), 80, caption);
        assert!(row.label.is_none());
    }

    /// iTerm2 cannot draw part of a picture, so a cut box shows its outline
    /// and its caption instead of staying empty.
    #[test]
    fn a_cut_off_picture_shows_its_caption_under_iterm2() {
        let (d, app) = picture_note(15, 2, crate::image::Protocol::Iterm2);
        let buf = render_to(&app, 80, 24);
        let p = placed(&app)[0];
        assert!(!p.whole());
        let first = row_text(&buf, p.y);
        assert!(first.contains("photo.png \u{b7} 400\u{d7}400"), "{first:?}");
        assert!(first.contains('\u{256d}'), "the box's top edge: {first:?}");
        assert!(row_text(&buf, p.y + 1).contains('\u{2502}'), "its sides below");
        std::fs::remove_dir_all(&d).ok();
    }

    /// The rows of the box a placement covers on screen.
    fn box_rows(buf: &ratatui::buffer::Buffer, p: &crate::render::Placement) -> Vec<String> {
        (p.y..p.y + p.shown).map(|y| row_text(buf, y)).collect()
    }

    /// A picture coming into view from the bottom or the top is empty under
    /// iTerm2 until all of it is on screen. Its box says so in the middle of
    /// the part that shows, once, so the outline reads as a placeholder
    /// rather than as a broken picture. Under kitty the part that shows is
    /// drawn, and there is nothing to explain.
    #[test]
    fn a_cut_off_picture_says_why_it_is_empty() {
        const HINT: &str = "shown once it is all on screen";
        for (proto, outlined) in [(crate::image::Protocol::Iterm2, true), (crate::image::Protocol::Kitty, false)] {
            for from_top in [false, true] {
                let (d, mut app) = if from_top { picture_note(0, 14, proto) } else { picture_note(15, 2, proto) };
                if from_top {
                    app.buffer.cursor = Cursor::new(14, 0);
                    app.active = crate::render::conceal::ActiveSet::none();
                }
                // Tall enough for the whole 20-row box once it is scrolled in.
                let buf = render_to(&app, 80, 30);
                let p = placed(&app)[0];
                let what = format!("{proto:?}, from the top {from_top}: {p:?}");
                assert!(!p.whole() && p.shown >= 3, "{what}");
                assert_eq!(p.skip > 0, from_top, "{what}");
                let rows = box_rows(&buf, &p);
                let hinted: Vec<usize> = (0..rows.len()).filter(|&i| rows[i].contains(HINT)).collect();
                if outlined {
                    assert_eq!(hinted, [usize::from(p.shown / 2)], "{what}\n{}", rows.join("\n"));
                    assert!(rows[0].contains("photo.png"), "the caption stays on the first row: {what}");
                    // Centred between the box's sides.
                    let row: Vec<char> = rows[hinted[0]].chars().collect();
                    let l = row.iter().position(|&c| c == '\u{2502}').unwrap();
                    let r = row.iter().rposition(|&c| c == '\u{2502}').unwrap();
                    let inner: String = row[l + 1..r].iter().collect();
                    let pad = inner.len() - inner.trim_start().len();
                    let tail = inner.len() - inner.trim_end().len();
                    assert!(pad.abs_diff(tail) <= 1, "{inner:?}");
                    assert_eq!(r - l - 1, usize::from(p.cols) - 2, "the box keeps its width");
                } else {
                    assert!(hinted.is_empty() && !rows.join("").contains('\u{2502}'), "{what}");
                }
                if outlined && !from_top {
                    // On a screen it can never be all on, it says that instead.
                    let buf = render_to(&app, 80, 24);
                    let p = placed(&app).pop().unwrap();
                    let rows = box_rows(&buf, &p).join("\n");
                    assert!(!rows.contains(HINT) && rows.contains("too tall to show on this screen"), "{what}\n{rows}");
                }
                std::fs::remove_dir_all(&d).ok();
            }
        }
    }

    /// One that can never be all on screen says that instead, and a box too
    /// narrow for either line falls back to a shorter one, then to none.
    #[test]
    fn a_picture_too_tall_for_the_screen_says_so() {
        use crate::transclude::preview::Picture;
        let picture = Picture { cols: 30, rows: 20, payload: [1].into(), id: 9 };
        let mut app = app_with("x\n");
        app.image_protocol = crate::image::Protocol::Iterm2;
        // Text area rows 1..9, the box's row 5 on row 1: rows 5..13 show,
        // and the middle one is row 9, drawn on row 5.
        let rect = Rect { x: 4, y: 5, width: 60, height: 1 };
        let row = picture_row(&app, &picture, 3, 0, 9, rect, (1, 9), 80, "tall.png");
        let texts = row.hint.expect("the middle row explains");
        assert_eq!(texts[0], "too tall to show on this screen");
        assert_eq!(hint_row(30, texts), format!("\u{2502}{}too tall to show{}\u{2502}", " ".repeat(6), " ".repeat(6)));
        assert_eq!(hint_row(40, texts), format!("\u{2502}   {}    \u{2502}", texts[0]));
        assert_eq!(hint_row(12, texts), outline_row(12, Edge::Middle, None), "nothing that fits: just the sides");
        for at in [5, 8, 10, 12] {
            let row = picture_row(&app, &picture, 3, 0, at, Rect { y: 1 + at as u16 - 5, ..rect }, (1, 9), 80, "tall.png");
            assert!(row.hint.is_none(), "only the middle row: {at}");
        }
        // A short picture cut off at the bottom has room to show once scrolled.
        let short = Picture { rows: 6, ..picture.clone() };
        let row = picture_row(&app, &short, 3, 0, 2, Rect { y: 7, ..rect }, (1, 10), 80, "short.png");
        assert_eq!(row.hint.map(|t| t[0]), Some("shown once it is all on screen"));
        // Kitty draws the part on screen: no hint.
        app.image_protocol = crate::image::Protocol::Kitty;
        assert!(picture_row(&app, &picture, 3, 0, 9, rect, (1, 9), 80, "tall.png").hint.is_none());
    }

    /// A picture wholly on screen is drawn as before: blank cells under a
    /// pixel protocol, a whole placement, no caption in the box.
    #[test]
    fn a_whole_picture_is_unchanged() {
        for proto in [crate::image::Protocol::Iterm2, crate::image::Protocol::Kitty] {
            let (d, app) = picture_note(1, 2, proto);
            let buf = render_to(&app, 80, 40);
            let p = placed(&app)[0];
            assert!(p.whole(), "{p:?}");
            for y in p.y..p.y + p.rows {
                let row = row_text(&buf, y);
                assert!(!row.contains('\u{2502}') && !row.contains("photo"), "{y}: {row:?}");
            }
            assert!(row_text(&buf, p.y + p.rows).contains("photo.png"), "caption under it");
            std::fs::remove_dir_all(&d).ok();
        }
    }

    /// An `![[…]]` line draws its target in place…
    #[test]
    fn an_embed_expands_where_it_sits() {
        let (d, app) = composition("top\n\n![[frag]]\n\ntail\n", "# Frag\n\nfragment body\n");
        let rows: Vec<String> = (0..24).map(|y| row_text(&render_to(&app, 80, 24), y)).collect();
        let all = rows.join("\n");

        assert!(all.contains("fragment body"), "the target is drawn");
        assert!(all.contains("frag"), "…under its label");
        assert!(!all.contains("![["), "and its source is not");
        // The composition's own text still surrounds it, in order.
        let top = rows.iter().position(|r| r.contains("top")).unwrap();
        let body = rows.iter().position(|r| r.contains("fragment body")).unwrap();
        let tail = rows.iter().position(|r| r.contains("tail")).unwrap();
        assert!(top < body && body < tail);
        std::fs::remove_dir_all(&d).ok();
    }

    /// …and shows its RAW source when the cursor is on it, exactly as
    /// `**bold**` does. This is the active-line rule applied to embeds, and it is
    /// what keeps the cursor from ever being inside transcluded text.
    #[test]
    fn the_active_embed_line_shows_its_source() {
        let (d, mut app) = composition("top\n\n![[frag]]\n", "fragment body\n");
        app.buffer.cursor = Cursor::new(2, 0);
        app.active = crate::render::conceal::ActiveSet { start: 2, end: 2 };

        let buf = render_to(&app, 80, 24);
        let all: String = (0..24).map(|y| row_text(&buf, y)).collect::<Vec<_>>().join("\n");
        assert!(all.contains("![[frag]]"), "the cursor's line is raw");
        assert!(!all.contains("fragment body"), "so it is not expanded");
        std::fs::remove_dir_all(&d).ok();
    }

    /// Embedded markdown is never the active line, so it always shows its
    /// finished form — an embedded `# Heading` reads as a heading.
    #[test]
    fn embedded_markdown_is_concealed_like_any_other_line() {
        // The embed must not be on line 0 — that is where the cursor starts,
        // and the active line renders raw.
        let (d, app) = composition("top\n![[frag]]\n", "# Frag title\n\nwith **bold** in it\n");
        let buf = render_to(&app, 80, 24);
        let all: String = (0..24).map(|y| row_text(&buf, y)).collect::<Vec<_>>().join("\n");

        assert!(all.contains("Frag title"));
        assert!(!all.contains("# Frag title"), "the heading marker is concealed");
        assert!(all.contains("bold") && !all.contains("**bold**"));
        std::fs::remove_dir_all(&d).ok();
    }

    /// An embedded line counts its tabs' stops from its concealed cells, as
    /// a concealed line of the document does, and wraps on the cells it
    /// draws: a link's hidden URL takes no room in the box.
    #[test]
    fn an_embedded_line_counts_stops_and_wraps_on_its_concealed_cells() {
        let url = "https://example.com/a/really/long/path/that/goes/on/and/on/for/a/while";
        let frag = format!("[a](url)\tb\n\n**cd**\te\n\nx\ty\n\n[f]({url}) tail\n");
        let (d, mut app) = composition("top\n![[frag]]\n", &frag);
        // Parsed first with concealment off, where the embed line shows its
        // source: turning it on wraps the embed again, concealed.
        app.config.layout.conceal = false;
        app.config.layout.stable_gutter = false;
        render_to(&app, 80, 24);
        app.config.layout.conceal = true;
        let buf = render_to(&app, 80, 24);
        for (first, after) in [("a", "b"), ("c", "e"), ("x", "y")] {
            let y = (0..24).find(|&y| row_text(&buf, y).contains(after)).unwrap();
            let row = row_text(&buf, y);
            assert_eq!(cell_of(&buf, y, after) - cell_of(&buf, y, first), 4, "{first}…{after}: {row:?}");
        }
        assert!((0..24).any(|y| row_text(&buf, y).contains("f tail")), "the URL takes no room");

        std::fs::remove_dir_all(&d).ok();
    }

    /// An embedded line is drawn from the same concealed text it was wrapped
    /// on: a row is a slice of the whole line's drawn text, so a span cut
    /// across two rows shows no markers on either, and no row is wider than
    /// the box. `**abcdefgh** z` at 8 cells used to draw `**abcdef` and drop
    /// `gh`, re-concealing the source `**abcdefgh` on its own.
    #[test]
    fn an_embedded_row_draws_the_concealed_text_it_was_wrapped_on() {
        let frag = "**abcdefgh** z\n\n**ijklmnop\tq**\n\nsee [link text](url) end\n";
        for border in [false, true] {
            let (d, mut app) = composition("top\n![[frag]]\n", frag);
            app.config.transclude.border = border;
            // The box's inner width is 8 either way.
            app.config.layout.measure = if border { 12 } else { 8 };
            let buf = render_to(&app, 40, 24);
            let rows: Vec<String> = (0..24).map(|y| row_text(&buf, y)).collect();
            let screen = rows.join("\n");
            assert!(screen.contains("abcdefgh") && screen.contains('z'), "border {border}:\n{screen}");
            assert!(screen.contains("ijklmnop"), "border {border}:\n{screen}");
            assert!(screen.contains("link") && screen.contains("text") && screen.contains("end"), "{screen}");
            for raw in ["*", "[", "]", "(", "url"] {
                assert!(!screen.contains(raw), "border {border}: {raw:?} drawn:\n{screen}");
            }
            // `q` is on a continuation row that starts at line cell 8: its
            // tab reaches 12, 4 cells past the row's first.
            let first = rows.iter().position(|r| r.contains("ijklmnop")).unwrap() as u16;
            let q = rows.iter().position(|r| r.contains('q')).unwrap() as u16;
            assert_eq!(q, first + 1, "border {border}:\n{screen}");
            assert_eq!(cell_of(&buf, q, "q") - cell_of(&buf, first, "i"), 4, "border {border}:\n{screen}");
            // Each row wears its slice of the line's styles: the bold span
            // runs on through the row the wrap cut it onto, and stops.
            let bold = |y: u16, sym: &str| buf[(cell_of(&buf, y, sym), y)].modifier.contains(Modifier::BOLD);
            let abc = rows.iter().position(|r| r.contains("abcdefgh")).unwrap() as u16;
            let z = rows.iter().position(|r| r.contains('z')).unwrap() as u16;
            assert!(bold(abc, "h") && bold(first, "p") && bold(q, "q"), "border {border}");
            assert!(!bold(z, "z"), "border {border}");
            // Every body row is padded to one straight right edge.
            if border {
                let edges: Vec<usize> = rows
                    .iter()
                    .filter(|r| r.contains('\u{2502}'))
                    .map(|r| r.trim_end().chars().count())
                    .collect();
                assert!(edges.len() >= 5 && edges.windows(2).all(|w| w[0] == w[1]), "{screen}");
            }
            std::fs::remove_dir_all(&d).ok();
        }
    }

    /// Turning preview off puts the source back, and the row count with it.
    #[test]
    fn embed_preview_is_a_toggle() {
        let (d, mut app) = composition("top\n![[frag]]\n", "alpha\nbeta\ngamma\n");
        let rows_on = {
            let mut c = app.cache.borrow_mut();
            c.sync(&app, 40);
            c.total_rows()
        };
        app.embed_mode = crate::transclude::Mode::Off;
        let rows_off = {
            let mut c = app.cache.borrow_mut();
            c.sync(&app, 40);
            c.total_rows()
        };
        assert!(rows_on > rows_off, "expanding adds rows: {rows_on} vs {rows_off}");

        let all: String = (0..24)
            .map(|y| row_text(&render_to(&app, 80, 24), y))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!all.contains("alpha"), "the target is not drawn with preview off");
        // The line is inactive, so it still CONCEALS its `[[ ]]` markers like
        // any other wiki link — off means "not expanded", not "not styled".
        assert!(all.contains("frag"));
        std::fs::remove_dir_all(&d).ok();
    }

    /// The diff view draws both versions on one row, and a FILLER where a side
    /// has no line at all. The filler is the load-bearing part: without it the
    /// two columns drift apart and the alignment is decoration.
    #[test]
    fn the_diff_view_draws_both_sides_with_fillers() {
        let mut app = app_with("keep\nmine\ntail\n");
        app.diff = Some(crate::diff::DiffView::new(
            0,
            "notes.md".into(),
            vec!["keep".into(), "mine".into(), "tail".into()],
            vec!["keep".into(), "theirs".into(), "extra".into(), "tail".into()],
            None,
        ));

        let buf = render_to(&app, 80, 24);
        let rows: Vec<String> = (0..24).map(|y| row_text(&buf, y)).collect();
        let screen = rows.join("\n");

        assert!(screen.contains("diff: notes.md"), "titled:\n{screen}");
        assert!(screen.contains("live") && screen.contains("file — on disk"), "{screen}");

        // The edited line: both versions on ONE row, in that order.
        let changed = rows
            .iter()
            .find(|r| r.contains("mine") && r.contains("theirs"))
            .expect("the changed line shows both sides:\n{screen}");
        assert!(
            changed.find("mine") < changed.find("theirs"),
            "buffer on the left: {changed:?}"
        );

        // The inserted line exists only on the right, so its row carries a
        // filler bar on the left and the text on the right.
        let added = rows
            .iter()
            .find(|r| r.contains("extra"))
            .expect("the added line is on screen");
        assert!(
            added.contains('\u{2504}'),
            "the buffer side is filled, not blank: {added:?}"
        );

        // Nothing of the document underneath leaks through the takeover.
        assert!(!screen.contains("words"), "no status line behind it:\n{screen}");
    }

    /// The view covers the status line, so a message about it — a refused
    /// `w`, which leaves it open — has to be drawn inside it or not at all.
    #[test]
    fn the_diff_view_shows_a_message_inside_it() {
        let mut app = app_with("x\n");
        app.diff = Some(crate::diff::DiffView::new(
            0,
            "notes.md".into(),
            vec!["mine".into()],
            vec!["theirs".into()],
            None,
        ));
        let screen = |app: &App| {
            let buf = render_to(app, 70, 12);
            (0..12).map(|y| row_text(&buf, y)).collect::<Vec<_>>()
        };
        assert!(!screen(&app).join("\n").contains("read-only"));

        app.flash = Some(crate::app::Flash {
            text: Some("read-only — nothing written".into()),
            kind: crate::app::FlashKind::Error,
            expires_at: std::time::Instant::now() + std::time::Duration::from_secs(60),
        });
        let rows = screen(&app);
        let all = rows.join("\n");
        assert!(all.contains("read-only — nothing written"), "drawn in the view:\n{all}");
        assert!(all.contains("mine") && all.contains("theirs"), "over nothing it shows:\n{all}");
        assert!(all.contains("w commit"), "the keys stay up:\n{all}");
    }

    /// The message row is always reserved, and the keys scroll by the same
    /// body height the drawing uses: at the bottom (`G`), the last row is on
    /// screen above the message, and a message coming or going moves nothing.
    #[test]
    fn the_diff_view_keeps_its_last_row_clear_of_the_message() {
        let mut app = app_with("x\n");
        let lines = |p: &str| (0..30).map(|i| format!("{p}{i}")).collect::<Vec<String>>();
        let mut view = crate::diff::DiffView::new(0, "n.md".into(), lines("mine"), lines("file"), None);
        view.scroll = view.rows() - crate::diff::DiffView::body_height(12);
        app.diff = Some(view);
        let screen = |app: &App| {
            let buf = render_to(app, 70, 12);
            (0..12).map(|y| row_text(&buf, y)).collect::<Vec<_>>()
        };
        let quiet = screen(&app);
        assert!(quiet.iter().any(|r| r.contains("mine29")), "{}", quiet.join("\n"));

        app.flash = Some(crate::app::Flash {
            text: Some("a message".into()),
            kind: crate::app::FlashKind::Info,
            expires_at: std::time::Instant::now() + std::time::Duration::from_secs(60),
        });
        let loud = screen(&app);
        let changed: Vec<usize> = (0..12).filter(|&y| quiet[y] != loud[y]).collect();
        assert_eq!(changed.len(), 1, "only the message row:\n{}", loud.join("\n"));
        assert!(loud[changed[0]].contains("a message"));
        let last = loud.iter().position(|r| r.contains("mine29")).expect("still on screen");
        assert!(last < changed[0], "above the message:\n{}", loud.join("\n"));

        // From the top too: the message covers no difference, and without
        // one the body shows no more rows than the keys scroll by.
        app.diff.as_mut().unwrap().scroll = 0;
        let shown = |rows: &[String]| rows.iter().filter(|r| r.contains("mine")).count();
        let body = crate::diff::DiffView::body_height(12);
        assert_eq!(shown(&screen(&app)), body);
        app.flash = None;
        assert_eq!(shown(&screen(&app)), body);
    }

    /// The merge selection has to be VISIBLE, or the reader is committing a
    /// document they cannot read. Two things carry it: the losing side is struck
    /// out, and the divider glyph points at the side that wins.
    #[test]
    fn the_diff_view_shows_which_side_wins() {
        use crate::diff::Side;
        use ratatui::style::Modifier;

        let mut app = app_with("x\n");
        app.diff = Some(crate::diff::DiffView::new(
            0,
            "notes.md".into(),
            vec!["keep".into(), "mine".into(), "tail".into()],
            vec!["keep".into(), "theirs".into(), "tail".into()],
            None,
        ));

        // Find the row carrying both versions, and a cell inside each column.
        let probe = |app: &App| -> (String, bool, bool) {
            let buf = render_to(app, 60, 12);
            let y = (0..12)
                .find(|y| row_text(&buf, *y).contains("mine"))
                .expect("the changed row is on screen");
            let row = row_text(&buf, y);
            let struck = |needle: &str| -> bool {
                let at = row.find(needle).expect("column text present") as u16;
                buf[(at, y)].modifier.contains(Modifier::CROSSED_OUT)
            };
            // The divider is the one cell that is neither column's text.
            let bar = row
                .chars()
                .find(|c| matches!(c, '\u{25c0}' | '\u{25b6}' | '\u{25c6}'))
                .map(String::from)
                .unwrap_or_default();
            (bar, struck("mine"), struck("theirs"))
        };

        app.diff.as_mut().unwrap().set_all(Side::Live);
        let (bar, mine_out, theirs_out) = probe(&app);
        assert_eq!(bar, "\u{25c0}", "the glyph points left, at live");
        assert!(!mine_out, "the surviving side reads normally");
        assert!(theirs_out, "and the losing side is struck out");

        app.diff.as_mut().unwrap().set_all(Side::File);
        let (bar, mine_out, theirs_out) = probe(&app);
        assert_eq!(bar, "\u{25b6}", "and right, at file");
        assert!(mine_out);
        assert!(!theirs_out);

        // Both kept needs no visual vocabulary of its own: nothing is struck.
        app.diff.as_mut().unwrap().set_all(Side::Both);
        let (bar, mine_out, theirs_out) = probe(&app);
        assert_eq!(bar, "\u{25c6}");
        assert!(!mine_out && !theirs_out, "both survive, so neither is struck");
    }

    /// The conflict marker reaches the status line, riding on the FILENAME so a
    /// reader who trimmed `[status] show` down cannot switch it off by accident.
    ///
    /// It is only ever drawn where it means something: a conflict exists solely
    /// on a modified buffer, since a clean one is reloaded instead of flagged.
    #[test]
    fn a_conflicted_file_is_marked_on_the_status_line() {
        let mut app = app_with("hi\n");
        app.buffer.path = Some(std::path::PathBuf::from("notes.md"));
        // A flash whose text is `None` is what asks for the DEFAULT status
        // content (file, position, words) — `status_text` shows nothing at all
        // without one, which is how `touch_status` works.
        let default_content = || crate::app::Flash {
            text: None,
            kind: crate::app::FlashKind::Info,
            expires_at: std::time::Instant::now() + std::time::Duration::from_secs(60),
        };
        app.flash = Some(default_content());

        let clean = status_text(&app).unwrap_or_default();
        assert!(clean.contains("notes.md"), "got: {clean:?}");
        assert!(
            !clean.contains(&app.config.glyphs.conflict),
            "nothing to warn about yet: {clean:?}"
        );

        app.buffer.conflict = true;
        let marked = status_text(&app).unwrap_or_default();
        assert!(
            marked.contains(&format!("notes.md {}", app.config.glyphs.conflict)),
            "the marker sits with the name: {marked:?}"
        );

        // Empty turns it off, the way every other glyph does.
        app.config.glyphs.conflict = String::new();
        let off = status_text(&app).unwrap_or_default();
        assert!(off.contains("notes.md"), "{off:?}");
        assert_eq!(off.trim_end(), off, "and leaves no dangling space");
    }

    /// A status message too long for the measure is ELIDED, not silently cut.
    /// The end is the half that gets lost, and for an error that is the half
    /// saying what to do about it — so the reader has to be able to see that
    /// something was dropped.
    #[test]
    fn an_overlong_status_says_it_was_cut() {
        let mut app = app_with("hi\n");
        // Set the flash directly: `notify` is private, and what is under test
        // is the RENDERING of an over-long one, not how it got there.
        app.flash = Some(crate::app::Flash {
            text: Some("x".repeat(400)),
            kind: crate::app::FlashKind::Error,
            expires_at: std::time::Instant::now() + std::time::Duration::from_secs(60),
        });

        let buf = render_to(&app, 60, 10);
        let rows: Vec<String> = (0..10).map(|y| row_text(&buf, y)).collect();
        let status = rows
            .iter()
            .find(|r| r.contains('x'))
            .expect("the message is on screen");
        assert!(status.contains('\u{2026}'), "elided: {status:?}");
        let lay = Layout::compute(&app.config.layout, 60, 10 - STATUS_ROWS, 0);
        assert!(
            display_width(status.trim()) as usize <= lay.measure as usize,
            "and inside the measure: {status:?}"
        );
    }

    /// `transclude.border` promises a "labelled box", and a box has four sides.
    /// It used to have three: the rules ran to the measure and the body rows
    /// stopped wherever their text did, which read as a broken frame.
    #[test]
    fn the_embed_box_closes_on_every_row() {
        let (d, app) = composition(
            "top\n![[frag]]\n",
            "# Frag\n\nshort\n\na much longer line of prose that has to wrap at least once\n",
        );
        let buf = render_to(&app, 80, 24);
        let lay = Layout::compute(&app.config.layout, 80, 24 - STATUS_ROWS, 0);
        let right = lay.margin_left + lay.measure - 1;
        let left = lay.margin_left;

        let mut corners = (0, 0);
        let mut bars = 0;
        for y in 0..24 {
            let l = buf[(left, y)].symbol().to_string();
            let r = buf[(right, y)].symbol().to_string();
            match l.as_str() {
                "\u{256d}" => {
                    corners.0 += 1;
                    assert_eq!(r, "\u{256e}", "the top rule must close");
                }
                "\u{2570}" => {
                    corners.1 += 1;
                    assert_eq!(r, "\u{256f}", "the bottom rule must close");
                }
                "\u{2502}" => {
                    bars += 1;
                    assert_eq!(r, "\u{2502}", "every body row must reach the right bar");
                }
                _ => {}
            }
        }
        assert_eq!(corners, (1, 1), "one box");
        assert!(bars >= 4, "and its body rows, got {bars}");
        std::fs::remove_dir_all(&d).ok();
    }

    /// A label longer than the box elides rather than pushing the corner off.
    #[test]
    fn a_long_label_is_elided_not_overflowed() {
        // `composition` writes `frag.md`; give it the long name too, so the
        // link resolves before the first parse rather than after it.
        let (d, app) = composition(
            "top\n![[a-name-far-too-long-to-fit-inside-a-narrow-measure-at-all]]\n",
            "body\n",
        );
        std::fs::copy(
            d.join("frag.md"),
            d.join("a-name-far-too-long-to-fit-inside-a-narrow-measure-at-all.md"),
        )
        .unwrap();

        let buf = render_to(&app, 50, 20);
        let lay = Layout::compute(&app.config.layout, 50, 20 - STATUS_ROWS, 0);
        let right = lay.margin_left + lay.measure - 1;
        let top = (0..20)
            .find(|y| buf[(lay.margin_left, *y)].symbol() == "\u{256d}")
            .expect("a box");
        assert_eq!(buf[(right, top)].symbol(), "\u{256e}", "the corner survives");
        let text: String = (0..50).map(|x| buf[(x, top)].symbol()).collect();
        assert!(text.contains('\u{2026}'), "the label is elided: {text:?}");
        std::fs::remove_dir_all(&d).ok();
    }

    /// A click on transcluded text selects the line that produced it — there is
    /// no column in this rope to land on.
    #[test]
    fn clicking_an_embed_selects_its_source_line() {
        let (d, app) = composition("top\n![[frag]]\n", "aaa\nbbb\n");
        let area = Rect { x: 0, y: 0, width: 80, height: 24 };
        let _ = render_to(&app, 80, 24);

        let rows: Vec<String> = (0..24).map(|y| row_text(&render_to(&app, 80, 24), y)).collect();
        let y = rows.iter().position(|r| r.contains("bbb")).unwrap() as u16;
        let got = locate_click(&app, area, 40, y).expect("a position");
        assert_eq!(got.line, 1, "the `![[frag]]` line");
        assert_eq!(got.col, 0);
        std::fs::remove_dir_all(&d).ok();
    }

    /// A wrapped list item's continuation lines up under the item's
    /// content, not back at the left margin.
    #[test]
    fn a_wrapped_list_item_hangs_under_its_content() {
        let long = "- ".to_string() + &"word ".repeat(30);
        let mut app = app_with(&(long + "\n"));
        app.config.layout.measure = 30;
        let buf = render_to(&app, 60, 24);

        let rows: Vec<String> = (0..24).map(|y| row_text(&buf, y)).collect();
        let first = rows.iter().position(|r| r.contains("word")).unwrap();
        let indent = |s: &str| s.len() - s.trim_start().len();
        // The bullet's content column, and where the next row starts.
        let content = rows[first].find("word").unwrap();
        assert_eq!(indent(&rows[first + 1]), content, "continuation hangs");
        assert!(
            rows[first + 1].trim_start().starts_with("word"),
            "…and it is the item's own text"
        );
    }

    /// The rows of `doc` drawn at width `w`, from the row of its first line
    /// (`top`, where the cursor is) on, without the left margin.
    fn drawn(doc: &str, w: u16, measure: u16, tab_width: usize) -> Vec<String> {
        let mut app = app_with("");
        app.config.editor.tab_width = tab_width;
        app.config.layout.measure = measure;
        app.buffer.insert_str(Cursor::new(0, 0), &format!("top\n\n{doc}"));
        app.blocks = BlockCache::build(&app.buffer, app.config.markdown.math, tab_width);
        app.buffer.cursor = Cursor::new(0, 0);
        let all = rows(&render_to(&app, w, 24));
        let first = all.iter().position(|r| r.trim() == "top").expect("the top line");
        let margin = all[first].find("top").unwrap();
        all[first + 2..]
            .iter()
            .take_while(|r| !r.trim().is_empty())
            .map(|r| r.chars().skip(margin).collect())
            .collect()
    }

    /// A list inside a quote draws as the same list outside it, after the
    /// bar: the bullet each depth wears, the indent and the guides.
    #[test]
    fn a_nested_list_in_a_quote_keeps_its_indent() {
        let list = "- a\n  - b\n    - c\n";
        let quoted = "> - a\n>   - b\n>     - c\n";
        assert_eq!(drawn(list, 60, 50, 4), ["• a", "  • b", "│   ◦ c"]);
        assert_eq!(drawn(quoted, 60, 50, 4), ["▎ • a", "▎   • b", "▎ │   ◦ c"]);
        // At tab width 2 the same lines are three levels.
        assert_eq!(drawn(quoted, 60, 50, 2), ["▎ • a", "▎ │ ◦ b", "▎ │ │ • c"]);
    }

    #[test]
    fn a_nested_quote_keeps_the_list_indent_too() {
        assert_eq!(drawn("> > - c\n> >   - d\n> >     - e\n", 60, 50, 4), ["▎ ▎ • c", "▎ ▎   • d", "▎ ▎ │   ◦ e"]);
    }

    #[test]
    fn an_ordered_list_in_a_quote_keeps_its_indent() {
        assert_eq!(drawn("1. one\n   1. two\n", 60, 50, 4), ["1. one", "   1. two"]);
        assert_eq!(drawn("> 1. one\n>    1. two\n", 60, 50, 4), ["▎ 1. one", "▎    1. two"]);
    }

    /// A tab after `>` is the marker's space and `tab_width - 1` columns of
    /// indent, as the list commands read it: the item nests as it would with
    /// those columns as spaces, and its text starts at the tab's stop, as the
    /// source line draws it under the cursor.
    #[test]
    fn a_tab_after_the_marker_is_its_space_and_the_indent() {
        assert_eq!(drawn("   - a\n       - b\n", 60, 50, 4), ["   • a", "│      ◦ b"]);
        // `>` and the tab reach cell 4, the stop.
        assert_eq!(drawn(">\t- a\n>\t    - b\n", 60, 50, 4), ["▎   • a", "▎ │     ◦ b"]);
        // At 2 the tab is the marker's space alone; the guide in its other
        // column has no cell left.
        assert_eq!(drawn(">\t- a\n>\t  - b\n", 60, 50, 2), ["▎ • a", "▎   ◦ b"]);
        // `>>` puts the tab at cell 2, the bars put it at cell 3: the bars'
        // tab is one cell, so `x` is at 4 either way.
        assert_eq!(drawn(">>\t- a\n", 60, 50, 4), ["▎ ▎ • a"]);
    }

    /// A concealed line counts its stops from the cells it draws, not the
    /// source's: `**a**\tx` shows `a`, so its tab reaches cell 4, where the
    /// revealed line's reaches 8. A mixed indent nests by the classifier's
    /// count (a space and a tab are 5 columns, so `b` is nested under `a`)
    /// and draws to the stop: the tab after the space reaches cell 4.
    #[test]
    fn a_concealed_line_counts_stops_from_its_drawn_cells() {
        assert_eq!(drawn("**a**\tx\n", 60, 50, 4), ["a   x"]);
        assert_eq!(drawn("- a\n \t- b\n", 60, 50, 4), ["• a", "│   ◦ b"]);
        assert_eq!(drawn("- a\n\t- b\n", 60, 50, 4), ["• a", "│   ◦ b"]);
        let mut app = app_with("- a\n \t- b\n");
        app.refresh_blocks();
        // The classifier's columns: the space and a whole `tab_width`.
        assert!(matches!(app.blocks.kinds[1], BlockKind::ListItem { depth: 5, .. }), "{:?}", app.blocks.kinds[1]);
        // Revealed, the source draws: the bullet at the tab's stop.
        app.buffer.cursor = Cursor::new(1, 0);
        app.active = crate::render::conceal::ActiveSet { start: 1, end: 1 };
        let buf = render_to(&app, 40, 6);
        let y = (0..buf.area.height).find(|&y| row_text(&buf, y).contains('b')).unwrap();
        let ya = (0..buf.area.height).find(|&y| row_text(&buf, y).contains('a')).unwrap();
        assert_eq!(cell_of(&buf, y, "-") - cell_of(&buf, ya, "\u{2022}"), 4, "{:?}", row_text(&buf, y));
    }

    /// A wrapped nested item hangs under its own text, as it does outside
    /// the quote.
    #[test]
    fn a_wrapped_item_in_a_quote_hangs_under_its_text() {
        let words = "word ".repeat(10);
        assert_eq!(
            drawn(&format!("> - a\n>   - {words}\n"), 60, 30, 4),
            ["▎ • a", "▎   • word word word word", "      word word word word", "      word word"]
        );
        assert_eq!(
            drawn(&format!("- a\n  - {words}\n"), 60, 30, 4),
            ["• a", "  • word word word word word", "    word word word word word"]
        );
    }

    /// The line under the cursor shows its source, markers and spaces, in
    /// the column it is drawn at, and the caret sits on the char it is on.
    #[test]
    fn the_quoted_item_under_the_cursor_is_raw() {
        let mut app = app_with("> - a\n>   - beta\n>     - c\n");
        app.buffer.cursor = Cursor::new(1, 6);
        app.active = crate::render::conceal::ActiveSet::compute(&app.mode, &app.buffer.cursor, None);
        let mut terminal = Terminal::new(TestBackend::new(60, 12)).unwrap();
        terminal.draw(|f| render(f, &app)).unwrap();
        let buf = terminal.backend().buffer().clone();
        let all = rows(&buf);
        let a = all.iter().position(|r| r.contains("▎ • a")).unwrap_or_else(|| panic!("{all:#?}"));
        let margin = all[a].find('▎').unwrap();
        let cells = |y: usize| all[y].chars().skip(margin).collect::<String>();
        assert_eq!(cells(a + 1), ">   - beta");
        assert_eq!(cells(a + 2), "▎ │   ◦ c");
        let at = terminal.get_cursor_position().unwrap();
        assert_eq!(buf[(at.x, at.y)].symbol(), "b");
        assert_eq!(at.y as usize, a + 1);
    }

    /// A click on a nested item lands on the char drawn there: the bar is
    /// the line's start, the bullet its `-`, a letter that letter.
    #[test]
    fn a_click_on_a_quoted_item_lands_on_its_char() {
        for (doc, tw) in [("> - a\n>   - beta\n", 4), ("> - a\n>\t  - beta\n", 4)] {
            let mut app = app_with(&format!("top\n\n{doc}"));
            app.config.editor.tab_width = tw;
            app.buffer.cursor = Cursor::new(0, 0);
            let area = Rect { x: 0, y: 0, width: 60, height: 12 };
            let all = rows(&render_to(&app, 60, 12));
            let y = all.iter().position(|r| r.contains("beta")).unwrap();
            let x = |s: &str| all[y].find(s).map(|b| all[y][..b].chars().count()).unwrap() as u16;
            let line = app.buffer.line_text(3);
            let src = |c: char| line.chars().position(|x| x == c).unwrap();
            let at = |col| locate_click(&app, area, col, y as u16).unwrap();
            assert_eq!(at(x("▎")), Cursor::new(3, 0), "{doc:?}");
            let bullet = if all[y].contains('•') { "•" } else { "◦" };
            assert_eq!(at(x(bullet)), Cursor::new(3, src('-')), "{doc:?}");
            assert_eq!(at(x("beta") + 2), Cursor::new(3, src('t')), "{doc:?}");
        }
    }

    #[test]
    fn compact_quotes_draw_the_same_rows_as_spaced_quotes() {
        for (compact, spaced, expected) in [
            (">>- a", "> > - a", "▎ ▎ • a"),
            ("> >- a", "> > - a", "▎ ▎ • a"),
            (">>text", "> > text", "▎ ▎ text"),
            (">>  - b", "> >  - b", "▎ ▎  • b"),
            (">>   - b", "> >   - b", "▎ ▎ │ ◦ b"),
        ] {
            assert_eq!(drawn(compact, 60, 50, 2), [expected]);
            assert_eq!(drawn(spaced, 60, 50, 2), [expected]);
        }

        let expected = ["▎ ▎ • word word word", "      word word word"];
        for markers in [">>", "> >", "> > "] {
            assert_eq!(
                drawn(&format!("{markers}- word word word word word word"), 60, 22, 4),
                expected
            );
        }
    }

    #[test]
    fn compact_quote_clicks_and_selection_follow_the_source() {
        let area = Rect::new(0, 0, 60, 12);
        for source in [">>- beta", "> >- beta", ">>  - beta", ">>text", "> > - beta"] {
            let mut app = app_with(&format!("top\n\n{source}\n"));
            let lay = Layout::compute(&app.config.layout, 60, 12 - STATUS_ROWS, 0);
            let y = lay.top + 2;
            let buf = render_to(&app, 60, 12);
            let first_bar = cell_of(&buf, y, "▎");
            let body = if source.ends_with("beta") { "beta" } else { "text" };
            let body_x = cell_of(&buf, y, &body[..1]);
            let body_col = source.find(body).unwrap();
            let click = |x| locate_click(&app, area, x, y).unwrap();
            assert_eq!(click(first_bar), Cursor::new(2, 0));
            assert_eq!(click(first_bar + 2), Cursor::new(2, source.rfind('>').unwrap()));
            if let Some(bullet) = source.find('-') {
                assert_eq!(click(cell_of(&buf, y, "•")), Cursor::new(2, bullet));
            }
            let letter = click(body_x + 1);
            assert_eq!(letter, Cursor::new(2, body_col + 1));

            app.buffer.cursor = letter;
            app.mode = Mode::Visual;
            app.anchor = Some(Cursor::new(2, body_col));
            app.active = crate::render::conceal::ActiveSet::compute(&app.mode, &letter, app.anchor);
            let mut terminal = Terminal::new(TestBackend::new(60, 12)).unwrap();
            terminal.draw(|f| render(f, &app)).unwrap();
            assert_eq!(terminal.get_cursor_position().unwrap(), Position::new(body_x + 1, y));
            let buf = terminal.backend().buffer();
            assert_eq!(row_text(buf, y).trim(), source);
            assert_eq!(locate_click(&app, area, body_x + 1, y), Some(letter));
            let sel = app.theme.selection.to_ratatui();
            assert_eq!(buf[(body_x, y)].bg, sel);
            assert_eq!(buf[(body_x + 1, y)].bg, sel);
            assert_ne!(buf[(body_x + 2, y)].bg, sel);
        }
    }

    #[test]
    fn a_raw_compact_quote_wraps_before_the_shifted_edge() {
        let mut app = app_with(">>- abcdefghijklmnopqrstuvwxyz");
        app.config.layout.measure = 16;
        let buf = render_to(&app, 60, 12);
        let all = rows(&buf);
        let y = all.iter().position(|r| r.contains(">>-")).unwrap();
        let margin = (60 - 16) / 2;
        let text = |row: usize| all[row].chars().skip(margin).collect::<String>();
        assert_eq!(text(y), "  >>-");
        assert_eq!(text(y + 1), "      abcdefghij");
        assert_eq!(text(y + 2), "      klmnopqrst");
        assert_eq!(text(y + 3), "      uvwxyz");

        let mut app = app_with(">>abcdefghijklmn");
        app.config.layout.measure = 16;
        let all = rows(&render_to(&app, 60, 12));
        let y = all.iter().position(|r| r.contains(">>")).unwrap();
        // It breaks after the bars, as the concealed `▎ ▎ ` does.
        assert_eq!(all[y].chars().skip(margin).collect::<String>(), "  >>");
        assert_eq!(all[y + 1].chars().skip(margin).collect::<String>(), "abcdefghijklmn");
    }

    /// Prose must NOT hang — there is no content column to line up under.
    #[test]
    fn a_wrapped_paragraph_does_not_hang() {
        let mut app = app_with(&("word ".repeat(30) + "\n"));
        app.config.layout.measure = 30;
        let buf = render_to(&app, 60, 24);
        let rows: Vec<String> = (0..24).map(|y| row_text(&buf, y)).collect();
        let first = rows.iter().position(|r| r.contains("word")).unwrap();
        let indent = |s: &str| s.len() - s.trim_start().len();
        assert_eq!(indent(&rows[first]), indent(&rows[first + 1]));
    }

    /// `hanging_indent = false` goes back to a flush continuation.
    #[test]
    fn hanging_indent_honors_its_setting() {
        let long = "- ".to_string() + &"word ".repeat(30);
        let mut app = app_with(&(long + "\n"));
        app.config.layout.measure = 30;
        app.config.layout.hanging_indent = false;
        let buf = render_to(&app, 60, 24);
        let rows: Vec<String> = (0..24).map(|y| row_text(&buf, y)).collect();
        let first = rows.iter().position(|r| r.contains("word")).unwrap();
        let indent = |s: &str| s.len() - s.trim_start().len();
        assert_eq!(indent(&rows[first]), indent(&rows[first + 1]), "flush again");
    }

    /// A fenced body sits on a FLAT code background — across the
    /// whole measure, not just as far as the code happens to reach — with a
    /// colored bar in the margin one column to its left.
    #[test]
    fn fenced_code_gets_a_slab_and_a_gutter_bar() {
        let app = app_with("intro\n\n```rust\nfn x() {}\n```\n\nafter\n");
        let buf = render_to(&app, 80, 24);
        let lay = Layout::compute(&app.config.layout, 80, 24 - STATUS_ROWS, 0);
        let bar_x = lay.margin_left - 1;

        let bar = app.theme.fence_bar.to_ratatui();
        let rows: Vec<u16> = (0..buf.area().height)
            .filter(|y| buf[(bar_x, *y)].symbol() == "\u{258a}" && buf[(bar_x, *y)].fg == bar)
            .collect();
        assert_eq!(rows.len(), 3, "a bar on the fence open, body and close rows");

        // The body row's background reaches the far edge of the measure, well
        // past the end of `fn x() {}`.
        let body = rows[1];
        let code_bg = app.theme.code_bg.to_ratatui();
        let last = lay.margin_left + lay.measure - 1;
        assert_eq!(buf[(last, body)].bg, code_bg, "slab spans the whole measure");
        assert_ne!(
            buf[(bar_x, body)].bg,
            code_bg,
            "the bar hangs in the margin, outside the slab"
        );
        // Prose either side is untouched.
        assert_ne!(buf[(last, rows[0] - 1)].bg, code_bg);
        assert_ne!(buf[(bar_x, rows[2] + 1)].symbol(), "\u{258a}");
    }

    /// An empty `fence_bar` turns the bar off without disturbing the slab —
    /// the same "empty glyph means off" rule the indent guides follow.
    #[test]
    fn an_empty_fence_bar_glyph_draws_nothing() {
        let mut app = app_with("```\ncode\n```\n");
        app.config.glyphs.fence_bar = String::new();
        let buf = render_to(&app, 80, 24);
        let lay = Layout::compute(&app.config.layout, 80, 24 - STATUS_ROWS, 0);
        let bar_x = lay.margin_left - 1;
        let painted = (0..buf.area().height)
            .any(|y| buf[(bar_x, y)].fg == app.theme.fence_bar.to_ratatui());
        assert!(!painted, "no bar should be drawn");
    }

    /// Rows in the last column carrying the scroll-hint glyph.
    fn hint_rows(buf: &ratatui::buffer::Buffer) -> Vec<u16> {
        let x = buf.area().width - 1;
        (0..buf.area().height)
            .filter(|y| buf[(x, *y)].symbol() == "\u{2590}")
            .collect()
    }

    /// A document that fits shows no indicator at all — it is information, not
    /// furniture.
    #[test]
    fn scroll_hint_is_absent_when_the_document_fits() {
        let app = app_with("one\ntwo\nthree\n");
        let buf = render_to(&app, 80, 24);
        assert!(hint_rows(&buf).is_empty(), "short document should show no hint");
    }

    /// Overflow makes it appear, and it tracks the scroll position: at the top
    /// of the document the thumb is at the top, at the end it reaches the
    /// bottom row of the text area.
    #[test]
    fn scroll_hint_tracks_the_scroll_position() {
        let text: String = (0..200).map(|i| format!("line {i}\n")).collect();
        let mut app = app_with(&text);

        let buf = render_to(&app, 80, 24);
        let top_rows = hint_rows(&buf);
        assert!(!top_rows.is_empty(), "long document should show a hint");

        let lay = Layout::compute(&app.config.layout, 80, 24 - STATUS_ROWS, 0);
        assert_eq!(top_rows[0], lay.top, "thumb starts at the first text row");

        app.buffer.cursor = Cursor::new(199, 0);
        let buf = render_to(&app, 80, 24);
        let bottom_rows = hint_rows(&buf);
        assert!(!bottom_rows.is_empty());
        assert_eq!(
            *bottom_rows.last().unwrap(),
            lay.top + lay.height - 1,
            "thumb ends flush with the last text row"
        );
        assert!(bottom_rows[0] > top_rows[0], "thumb moved down");
        assert_eq!(bottom_rows.len(), top_rows.len(), "thumb keeps its length");
    }

    /// `Pane::scroll` is a `Cell` written back on every render specifically so
    /// `scroll_offset` sees the ACTUAL last-drawn top rather than a stale one.
    /// Without that write-back, a step that stays inside the padded view would
    /// still re-derive `top` from scratch each frame and the screen would
    /// scroll on every keystroke instead of staying put — the viewport
    /// "jumping around" on ordinary navigation.
    #[test]
    fn scroll_does_not_move_on_a_step_that_stays_inside_the_padded_view() {
        let text: String = (0..200).map(|i| format!("line {i}\n")).collect();
        let mut app = app_with(&text);

        let lay = Layout::compute(&app.config.layout, 80, 24 - STATUS_ROWS, 0);
        let height = lay.height as usize;
        let pad = (app.config.editor.scroll_off as usize).min(height.saturating_sub(1) / 2);

        // Step the cursor down one row per render, the way real keystrokes
        // drive it, past the point scrolling kicks in, with a little slack.
        let settle_row = height + pad + 3;
        for line in 0..=settle_row {
            app.buffer.cursor = Cursor::new(line, 0);
            render_to(&app, 80, 24);
        }
        let top_before = app.scroll_hint();
        assert!(top_before > 0, "should have scrolled by now");

        // One step up, still well inside the padded view: the top must not move.
        app.buffer.cursor = Cursor::new(settle_row - 1, 0);
        render_to(&app, 80, 24);
        assert_eq!(
            app.scroll_hint(),
            top_before,
            "scroll jumped on a move that stayed on screen"
        );
    }

    /// Turning it off leaves the margin clean.
    #[test]
    fn scroll_hint_honors_its_setting() {
        let text: String = (0..200).map(|i| format!("line {i}\n")).collect();
        let mut app = app_with(&text);
        app.config.layout.scroll_hint = false;
        let buf = render_to(&app, 80, 24);
        assert!(hint_rows(&buf).is_empty(), "disabled hint should not paint");
    }

    /// `layout.numbers` off (the default) draws no gutter at all — the text
    /// sits exactly where the margin alone puts it.
    #[test]
    fn numbers_off_draws_no_gutter() {
        let app = app_with("hello\n");
        assert_eq!(app.numbers, NumberMode::Off);
        let lay = Layout::compute(&app.config.layout, 80, 24 - STATUS_ROWS, 0);
        let buf = render_to(&app, 80, 24);
        let rows = rows(&buf);
        assert_eq!(
            rows[lay.top as usize].find("hello"),
            Some(lay.margin_left as usize)
        );
    }

    /// Absolute numbers the source line, 1-indexed, only on the row where
    /// each line begins.
    #[test]
    fn absolute_numbers_the_source_line_one_indexed() {
        let mut app = app_with("one\ntwo\nthree\n");
        app.numbers = NumberMode::Absolute;
        let lay = Layout::compute(&app.config.layout, 80, 24 - STATUS_ROWS, 0);
        let buf = render_to(&app, 80, 24);
        let rows = rows(&buf);
        let top = lay.top as usize;
        assert!(rows[top].contains("1 one"), "{:?}", rows[top]);
        assert!(rows[top + 1].contains("2 two"), "{:?}", rows[top + 1]);
        assert!(rows[top + 2].contains("3 three"), "{:?}", rows[top + 2]);
    }

    /// Relative numbers read `0` at the cursor's own line and count outward
    /// both ways, the way `relativenumber` does.
    #[test]
    fn relative_numbers_read_zero_at_the_cursor_and_count_outward() {
        let mut app = app_with("a\nb\nc\nd\ne\n");
        app.numbers = NumberMode::Relative;
        app.buffer.cursor = Cursor::new(2, 0); // "c"
        let lay = Layout::compute(&app.config.layout, 80, 24 - STATUS_ROWS, 0);
        let buf = render_to(&app, 80, 24);
        let rows = rows(&buf);
        let top = lay.top as usize;
        assert!(rows[top].contains("2 a"), "{:?}", rows[top]);
        assert!(rows[top + 1].contains("1 b"), "{:?}", rows[top + 1]);
        assert!(rows[top + 2].contains("0 c"), "{:?}", rows[top + 2]);
        assert!(rows[top + 3].contains("1 d"), "{:?}", rows[top + 3]);
        assert!(rows[top + 4].contains("2 e"), "{:?}", rows[top + 4]);
    }

    /// Only the row a line STARTS on gets a number; a wrapped continuation
    /// stays blank, the way Vim leaves the rest of a wrapped line's gutter.
    #[test]
    fn a_wrapped_continuation_row_shows_no_number() {
        let mut app = app_with(&format!("{}\n", "a".repeat(30)));
        app.config.layout.measure = 10;
        app.numbers = NumberMode::Absolute;
        let lay = Layout::compute(&app.config.layout, 80, 24 - STATUS_ROWS, 0);
        let buf = render_to(&app, 80, 24);
        let rows = rows(&buf);
        let top = lay.top as usize;
        assert!(rows[top].trim_start().starts_with('1'), "{:?}", rows[top]);
        assert!(
            !rows[top + 1].trim_start().starts_with(|c: char| c.is_ascii_digit()),
            "continuation row should carry no number: {:?}",
            rows[top + 1]
        );
    }

    /// A margin with no room for the gutter — `align = "left"`'s fixed
    /// 2 columns, with a document that needs 2 digits — goes without rather
    /// than drawing into the text, the same "no room, no draw" `fence_bar`
    /// already uses.
    #[test]
    fn numbers_with_no_room_in_the_margin_draw_nothing() {
        let text: String = (0..15).map(|i| format!("line {i}\n")).collect();
        let mut app = app_with(&text);
        app.config.layout.align = "left".into();
        app.numbers = NumberMode::Absolute;
        let lay = Layout::compute(&app.config.layout, 80, 24 - STATUS_ROWS, 0);
        let buf = render_to(&app, 80, 24);
        let rows = rows(&buf);
        assert_eq!(
            rows[lay.top as usize].find("line 0"),
            Some(lay.margin_left as usize),
            "text sits exactly at the margin, nothing squeezed in ahead of it"
        );
    }

    /// The active line renders its heading markers raw, which normally hangs
    /// them left into the margin (`line_left`). With numbers on, the
    /// number has to give up that same band — it shifts one band further
    /// left, in lockstep with the row, so the two sit side by side rather
    /// than fighting for the same columns (regression: they used to overlap,
    /// since only the row shifted and the number stayed put).
    #[test]
    fn a_revealed_heading_and_its_number_shift_together_without_overlapping() {
        let mut app = app_with("### Title\nmore\n");
        app.numbers = NumberMode::Absolute;
        app.buffer.cursor = Cursor::new(0, 0); // on the heading: it renders raw
        // A wide terminal, so the margin has room for both the reveal shift
        // and the gutter — the case the narrower one below does NOT have.
        let lay = Layout::compute(&app.config.layout, 120, 24 - STATUS_ROWS, 0);
        let gutter = number_gutter_width(NumberMode::Absolute, app.buffer.line_count(), lay.margin_left);
        assert!(gutter > 0, "test needs the number gutter to actually be reserved");
        let buf = render_to(&app, 120, 24);
        let row = &rows(&buf)[lay.top as usize];
        let heading_at = row.find("### Title").expect("the heading is drawn whole, not clipped");
        let digit_at = row
            .find(|c: char| c.is_ascii_digit())
            .expect("there was room for the number too, not just the heading");
        assert!(digit_at < heading_at, "number and markers overlapped: {row:?}");
    }

    /// When shifting the number clear of the markers would push it out of the
    /// margin entirely, the number is left off that ONE row rather than drawn
    /// over the heading or off the pane — the heading itself stays whole, and
    /// every other row keeps its own number.
    #[test]
    fn a_crowded_margin_drops_the_number_rather_than_overlap_the_heading() {
        let mut app = app_with("### Title\nmore\n");
        app.numbers = NumberMode::Absolute;
        app.buffer.cursor = Cursor::new(0, 0);
        // The default measure against an 80-column terminal leaves a 4-column
        // margin — room for the `### ` shift alone, or the gutter alone, but
        // not both together.
        let lay = Layout::compute(&app.config.layout, 80, 24 - STATUS_ROWS, 0);
        let buf = render_to(&app, 80, 24);
        let rows = rows(&buf);
        let top = lay.top as usize;
        assert!(rows[top].contains("### Title"), "the heading is whole: {:?}", rows[top]);
        assert!(rows[top + 1].trim_start().starts_with('2'), "the next row keeps its own number: {:?}", rows[top + 1]);
    }

    /// The cursor's line renders raw; the line below has its `#` concealed.
    /// This is the active-line invariant from `render::conceal`, exercised
    /// through the full frame.
    #[test]
    fn concealment_reveals_only_the_active_line() {
        let mut app = app_with("# One\n## Two\n");
        // Cursor starts on line 0.
        let buf = render_to(&app, 60, 8);
        let joined: String = (0..buf.area().height).map(|y| row_text(&buf, y)).collect();
        assert!(joined.contains("# One"), "active line 0 should be raw");
        assert!(joined.contains("Two"), "line 1 should be present");
        assert!(!joined.contains("## Two"), "inactive line 1 should hide its ##");

        // Move the cursor to line 1; now IT is raw and line 0 conceals.
        app.buffer.cursor = Cursor::new(1, 0);
        app.active = crate::render::conceal::ActiveSet::compute(&app.mode, &app.buffer.cursor, None);
        let buf = render_to(&app, 60, 8);
        let joined: String = (0..buf.area().height).map(|y| row_text(&buf, y)).collect();
        assert!(joined.contains("## Two"), "active line 1 should be raw");
        assert!(!joined.contains("# One"), "inactive line 0 should hide its #");
        assert!(joined.contains("One"), "line 0 text should remain");
    }

    /// Indent guides are a conceal op like any other, so they show
    /// on inactive lines and give way to the raw source under the cursor —
    /// the same bargain every marker makes.
    #[test]
    fn indent_guides_show_on_inactive_lines_only() {
        let mut app = app_with("- top\n    - nested\n");
        let buf = render_to(&app, 60, 12);
        let joined: String = (0..buf.area().height).map(|y| row_text(&buf, y)).collect();
        // One level at the default tab_width of 4: the guide takes the first
        // space, the marker becomes a hollow sub-bullet, "nested" never moves.
        assert!(joined.contains("│   ◦ nested"), "guide on the inactive line: {joined:?}");

        // The guide's color comes from the styled spans `indent::apply` colored
        // by depth, not from the conceal op — a plain Replace inherits.
        let (x, y) = (0..buf.area().height)
            .find_map(|y| {
                (0..buf.area().width).find(|&x| buf[(x, y)].symbol() == "│").map(|x| (x, y))
            })
            .expect("a guide glyph on screen");
        assert_eq!(buf[(x, y)].fg, app.theme.indent_colors[0].to_ratatui());

        // Cursor onto the nested line: it renders raw, guides included.
        app.buffer.cursor = Cursor::new(1, 0);
        app.active = crate::render::conceal::ActiveSet::compute(&app.mode, &app.buffer.cursor, None);
        let buf = render_to(&app, 60, 12);
        let joined: String = (0..buf.area().height).map(|y| row_text(&buf, y)).collect();
        assert!(joined.contains("    - nested"), "active line is its source");
        assert!(!joined.contains("│"), "…so no guide glyph anywhere: {joined:?}");
    }

    /// Paragraph focus dims text outside the cursor's paragraph.
    #[test]
    fn focus_mode_dims_other_paragraphs() {
        use crate::render::focus::{FocusMode, FocusRegion};
        let mut app = app_with("# Title\n\nbody words\n");
        app.focus = FocusMode::Paragraph; // cursor on line 0 -> region = line 0
        app.focus_region = FocusRegion::compute(&app.buffer, app.focus);
        let buf = render_to(&app, 60, 8);

        // A glyph from the out-of-focus paragraph is faint but keeps its color.
        let b = buf
            .content()
            .iter()
            .find(|c| c.symbol() == "b")
            .expect("'body words' should be on screen");
        assert!(
            b.modifier.contains(ratatui::style::Modifier::DIM),
            "out-of-focus text should be faint"
        );
        assert_eq!(b.fg, app.theme.text.to_ratatui(), "…but keep its syntax color");
    }

    /// Opening the command box dims the buffer behind it.
    #[test]
    fn command_mode_dims_the_buffer() {
        let mut app = app_with("hello there\n\nmore text\n");
        app.mode = Mode::Command(String::new());
        let buf = render_to(&app, 60, 20); // tall, so the box clears rows below the text
        let h = buf
            .content()
            .iter()
            .find(|c| c.symbol() == "h")
            .expect("body text on screen");
        assert!(
            h.modifier.contains(ratatui::style::Modifier::DIM),
            "buffer text should be dimmed behind the command box"
        );
    }

    /// The tree draws Neo-tree guide lines: a `├╴` elbow on each row, `└╴` on
    /// the last sibling, and a `│` column running down past a subtree whose
    /// parent still has siblings below it.
    #[test]
    fn tree_rows_draw_guides_and_icons() {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("shoin-frame-tree-{t}"));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub").join("deep.md"), "").unwrap();
        std::fs::write(dir.join("zeta.md"), "").unwrap();

        let mut app = app_with("hi\n");
        let mut tree = crate::tree::FileTree::open(dir.clone());
        tree.selected = tree.entries.iter().position(|e| e.name == "sub").unwrap();
        tree.activate(); // expand it
        app.tree = Some(tree);

        let buf = render_to(&app, 80, 10);
        let rows: Vec<String> = (0..4).map(|y| row_text(&buf, y)).collect();
        assert!(rows[1].starts_with("├╴"), "sub is not the last sibling: {:?}", rows[1]);
        assert!(rows[2].starts_with("│ └╴"), "deep.md hangs under sub: {:?}", rows[2]);
        assert!(rows[3].starts_with("└╴"), "zeta.md closes the tree: {:?}", rows[3]);

        // The markdown file's icon is colored as prose, not left plain.
        let icon_x = rows[3].chars().position(|c| c == '\u{f48a}').expect("markdown icon");
        assert_eq!(
            buf[(icon_x as u16, 3)].fg,
            app.theme.headings[0].to_ratatui(),
            "a .md file gets the prose-colored icon"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// `nerd_fonts = false` must not paint Private Use Area glyphs at anyone
    /// whose font has no icons — directories fall back to plain arrows.
    #[test]
    fn tree_without_nerd_fonts_uses_arrows() {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("shoin-frame-ascii-{t}"));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("zeta.md"), "").unwrap();

        let mut app = app_with("hi\n");
        app.config.glyphs.nerd_fonts = false;
        app.tree = Some(crate::tree::FileTree::open(dir.clone()));

        let buf = render_to(&app, 80, 10);
        let joined: String = (0..4).map(|y| row_text(&buf, y)).collect();
        assert!(joined.contains("▸ sub"), "a collapsed dir gets an arrow: {joined:?}");
        assert!(joined.contains("zeta.md"));
        assert!(
            !joined.chars().any(|c| ('\u{e000}'..='\u{f8ff}').contains(&c)),
            "no Private Use Area glyphs: {joined:?}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The finder overlay draws its query, its match count, and the matching
    /// paths — with the matched characters picked out in the accent color.
    #[test]
    fn finder_overlay_lists_matches_and_highlights_them() {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("shoin-frame-finder-{t}"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("alpha.md"), "").unwrap();
        std::fs::write(dir.join("beta.md"), "").unwrap();

        let mut app = app_with("hello there\n");
        let mut finder = crate::finder::Finder::open(dir.clone());
        finder.push_char('b');
        app.finder = Some(finder);

        let buf = render_to(&app, 60, 20);
        let joined: String = (0..buf.area().height).map(|y| row_text(&buf, y)).collect();
        assert!(joined.contains("find"), "the box is titled");
        assert!(joined.contains("> b"), "the query is echoed");
        assert!(joined.contains("1/2"), "matched / total files");
        assert!(joined.contains("beta.md"), "the match is listed");
        assert!(!joined.contains("alpha.md"), "the non-match is filtered out");

        // Result rows carry the same file-type icon the tree draws.
        let row = (0..buf.area().height)
            .find(|&y| row_text(&buf, y).contains("beta.md"))
            .expect("result row");
        let icon_x = row_text(&buf, row)
            .chars()
            .position(|c| c == '\u{f48a}')
            .expect("markdown icon on the result row");
        assert_eq!(
            buf[(icon_x as u16, row)].fg,
            app.theme.headings[0].to_ratatui(),
            "colored by type, like the tree"
        );

        // The matched 'b' of "beta.md" renders in the accent color, its
        // neighbours do not.
        let accent = app.theme.link.to_ratatui();
        // Char position, not byte: the row starts with a multi-byte "▸".
        let x = row_text(&buf, row).chars().position(|c| c == 'b').unwrap() as u16;
        assert_eq!(buf[(x, row)].fg, accent, "matched char is accented");
        assert_ne!(buf[(x + 1, row)].fg, accent, "the rest of the path is not");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A split draws both panes, each measuring its own width, with a divider
    /// between them — and only the focused one shows its raw (active) line.
    #[test]
    fn a_split_renders_two_panes_side_by_side() {
        let mut app = app_with("# Title\n\nbody text here\n");
        app.split_pane_for_test(true);

        let buf = render_to(&app, 100, 24);
        let rows: Vec<String> = (0..24).map(|y| row_text(&buf, y)).collect();
        let with_body: Vec<&String> = rows.iter().filter(|r| r.contains("body text here")).collect();
        assert_eq!(with_body.len(), 1, "one row, holding the text twice");
        let line = with_body[0];
        assert_eq!(line.matches("body text here").count(), 2, "once per pane: {line:?}");

        // The divider column is painted with the dim color, and nothing else is
        // drawn over it.
        let geo = app.layout.geometry(pane_area(&app, Rect { x: 0, y: 0, width: 100, height: 24 }));
        assert_eq!(geo.dividers.len(), 1);
        let x = geo.dividers[0].x;
        assert_eq!(buf[(x, 5)].bg, app.theme.text_dim.to_ratatui());

        // Panes have their own cursors, but CONCEALMENT is still per document:
        // the row index lives in its render cache, so the focused pane's active
        // line renders raw in both. Panes showing DIFFERENT documents do
        // diverge — the background one has no cursor, so it conceals
        // throughout.
        let heading_row = rows.iter().find(|r| r.contains("Title")).expect("the heading");
        assert_eq!(heading_row.matches("# Title").count(), 2, "{heading_row:?}");
    }

    /// A left-click maps back to the buffer line it landed on.
    #[test]
    fn click_maps_to_the_clicked_line() {
        let app = app_with("# One\n\nsecond paragraph here\n");
        let area = Rect { x: 0, y: 0, width: 60, height: 12 };
        // Row lay.top is line 0; two rows down is the (blank) line 1; three is 2.
        assert_eq!(locate_click(&app, area, 8, 2).map(|c| c.line), Some(0));
        assert_eq!(locate_click(&app, area, 8, 4).map(|c| c.line), Some(2));
        // Above the text area → no position.
        assert!(locate_click(&app, area, 8, 0).is_none());
    }

    /// A drag that wanders out of the text area clamps to the nearest edge
    /// instead of refusing, so a selection dragged off the top or the bottom
    /// goes on extending to the row the pointer is level with.
    #[test]
    fn a_drag_clamps_to_the_text_area() {
        let app = app_with("# One\n\nsecond paragraph here\n");
        let area = Rect { x: 0, y: 0, width: 60, height: 12 };
        // The row a click refuses is the first line to a drag.
        assert_eq!(locate_drag(&app, area, 8, 0).map(|c| c.line), Some(0));
        // Past the last row, and off the right edge of it: the end of the text.
        let end = locate_drag(&app, area, 59, 11).expect("a position");
        let last = app.buffer.rope.len_lines() - 1;
        assert_eq!(end.line, last, "the last line");
        // Left of the pane clamps back to its first column.
        assert_eq!(locate_drag(&app, area, 0, 2).map(|c| c.col), Some(0));
    }

    /// A drag in a terminal so small the focused pane has no width or height
    /// is not a position — and must not panic on an inverted clamp.
    #[test]
    fn a_drag_in_an_empty_pane_does_not_panic() {
        for (w, h) in [(3, 2), (1, 1)] {
            let mut app = app_with("# One\n\nsecond paragraph here\n");
            app.split_pane_for_test(true);
            let area = Rect { x: 0, y: 0, width: w, height: h };
            for col in 0..=w + 1 {
                for row in 0..=h + 1 {
                    let _ = locate_drag(&app, area, col, row);
                    let _ = locate_click(&app, area, col, row);
                }
            }
        }
    }

    /// The theme background fills the whole surface, so a theme renders on its
    /// own background rather than the terminal's.
    #[test]
    fn theme_background_is_painted() {
        let app = app_with("hello world\n");
        let buf = render_to(&app, 40, 6);
        let bg = app.theme.background.to_ratatui();
        // Every cell above the bottom row; that row is the hint bar, in its
        // own `status_bg` from edge to edge.
        let (w, h) = (buf.area.width, buf.area.height);
        assert!(
            (0..h - 1).all(|y| (0..w).all(|x| buf[(x, y)].bg == bg)),
            "every cell should carry the theme background"
        );
        let bar = app.theme.status_bg.to_ratatui();
        assert!((0..w).all(|x| buf[(x, h - 1)].bg == bar), "the bottom row is a bar");
        assert_ne!(bar, bg, "and it reads as one");
    }

    /// `layout.stable_gutter`: a heading's TEXT stays in the same column
    /// whether the cursor is on it (markers revealed) or not (concealed).
    #[test]
    fn a_stable_gutter_keeps_revealed_text_in_place() {
        let mut app = app_with("# Title\n\nbody\n");
        // Where the heading's "T" sits, anywhere on screen (padding moves rows).
        let column_of = |buf: &ratatui::buffer::Buffer| -> Option<u16> {
            (0..buf.area().height)
                .flat_map(|y| (0..buf.area().width).map(move |x| (x, y)))
                .find(|(x, y)| buf[(*x, *y)].symbol() == "T")
                .map(|(x, _)| x)
        };
        let has_hash = |buf: &ratatui::buffer::Buffer| -> bool {
            (0..buf.area().height)
                .flat_map(|y| (0..buf.area().width).map(move |x| (x, y)))
                .any(|(x, y)| buf[(x, y)].symbol() == "#")
        };

        // Cursor elsewhere: the heading is concealed, "Title" at the margin.
        app.buffer.cursor = Cursor::new(2, 0);
        app.active = crate::render::conceal::ActiveSet { start: 2, end: 2 };
        let concealed = render_to(&app, 60, 24);

        // Cursor on the heading: "## " comes back, into the gutter.
        app.buffer.cursor = Cursor::new(0, 0);
        app.active = crate::render::conceal::ActiveSet { start: 0, end: 0 };
        let revealed = render_to(&app, 60, 24);

        assert_eq!(column_of(&concealed), column_of(&revealed));
        assert!(column_of(&concealed).is_some(), "the heading should be drawn");
        assert!(
            has_hash(&revealed),
            "the markers should be on screen, just left of the text"
        );

        // Off, the text moves with its markers — the behavior being avoided.
        app.config.layout.stable_gutter = false;
        let unstable = render_to(&app, 60, 24);
        assert_ne!(column_of(&concealed), column_of(&unstable));
    }

    /// Where the first line of `doc` is drawn, revealed (the cursor on it) and
    /// concealed (the cursor two lines down): the cell column `needle` starts
    /// at in each, and the pane's text column.
    fn reveal_columns(doc: &str, needle: (&str, &str), stable: bool) -> (Option<u16>, Option<u16>, u16) {
        let mut app = app_with(&format!("{doc}\n\nother\n"));
        app.config.layout.stable_gutter = stable;
        let (w, h) = (120, 12);
        let lay = Layout::compute(&app.config.layout, w, h - STATUS_ROWS, 0);
        let column = |buf: &ratatui::buffer::Buffer, needle: &str| -> Option<u16> {
            let cells: Vec<String> = (0..w).map(|x| buf[(x, lay.top)].symbol().to_string()).collect();
            let want: Vec<String> = needle.chars().map(String::from).collect();
            (0..cells.len()).find(|&i| cells[i..].starts_with(&want)).map(|i| i as u16)
        };
        let mut at = |line: usize| {
            app.buffer.cursor = Cursor::new(line, 0);
            app.active = crate::render::conceal::ActiveSet { start: line, end: line };
            render_to(&app, w, h)
        };
        let revealed = at(0);
        let concealed = at(2);
        (column(&revealed, needle.0), column(&concealed, needle.1), lay.margin_left)
    }

    /// A tab in a quoted item's indent reaches its stop counted from the
    /// line's start: in `> \t- x` it fills cells 2 and 3, with its guide on
    /// 2, and the item's text is where the source puts it, with the gutter
    /// steady or not. Its guide is as wide as the tab is in the source, so
    /// where the bars are wider than the markers (`>> `, a bar and a space
    /// for each `>`), the item moves by that much and no more, as one
    /// indented with spaces does.
    #[test]
    fn a_quoted_indent_tab_reaches_its_stop_past_the_bar() {
        // The line, the cell of its guide and of `x` concealed, and of `x`
        // raw, from the bar or the first `>`.
        for (doc, guide, x, raw_x) in [
            ("> \t- x", 2u16, 6u16, 6u16),
            ("> \t\t- x", 2, 10, 10),
            ("> > \t- x", 4, 10, 10),
            (">> \t- x", 4, 7, 6),
            (">> - x", 0, 6, 5),
        ] {
            for stable in [false, true] {
                let (raw, shown, m) = reveal_columns(doc, ("x", "x"), stable);
                assert_eq!(shown, Some(m + x), "{doc:?}, stable_gutter {stable}");
                if !stable {
                    assert_eq!(raw, Some(m + raw_x), "{doc:?}");
                } else if x == raw_x {
                    assert_eq!(raw, shown, "{doc:?}");
                }
                if guide > 0 {
                    let (_, at, m) = reveal_columns(doc, ("x", "\u{2502}"), stable);
                    assert_eq!(at, Some(m + guide), "{doc:?}, stable_gutter {stable}");
                }
            }
        }
    }

    /// `layout.stable_gutter` moves a revealed line by its BLOCK markers
    /// only. A line that opens with math, emphasis or a link reveals at the
    /// text column like any other text: a display formula used to jump left
    /// by the width its TeX gains, out of the column, or to the pane's edge.
    #[test]
    fn a_stable_gutter_shifts_by_block_markers_only() {
        // (line, its start revealed, its start concealed, cells the revealed
        // start sits left of the text column)
        let long = "$$\\alpha\\beta\\gamma\\delta\\theta\\lambda\\mu\\pi\\sigma\\omega$$";
        let cases: [(&str, (&str, &str), u16); 6] = [
            ("$$E = mc^2$$", ("$$E", "E = mc"), 0),
            (long, ("$$\\alpha", "\u{3b1}\u{3b2}"), 0),
            ("$\\alpha$ decay", ("$\\alpha", "\u{3b1} decay"), 0),
            ("## $\\alpha$ decay", ("## $", "\u{3b1} decay"), 3),
            ("**Note:** read this", ("**Note", "Note"), 0),
            ("> - $x$", (">", "\u{258e}"), 0),
        ];
        for (line, needle, back) in cases {
            let (revealed, concealed, margin) = reveal_columns(line, needle, true);
            // A display block away from the cursor is laid out, centred, and
            // `a_layout_is_centred_in_the_room_its_indentation_leaves` holds
            // it there; here it is the revealed line that matters.
            if !line.starts_with("$$") {
                assert_eq!(concealed, Some(margin), "{line:?} concealed starts at the text column");
            }
            assert_eq!(revealed, Some(margin - back), "{line:?} revealed");
        }
        // The visible text of a line that opens with block markers stays put.
        let (revealed, concealed, _) = reveal_columns("## $\\alpha$ decay", (" decay", " decay"), true);
        assert_eq!(revealed.unwrap() - concealed.unwrap(), "$\\alpha$".len() as u16 - 1);
        let (revealed, concealed, _) = reveal_columns("> - $x$ y", ("$x", "x"), true);
        assert_eq!(revealed, concealed, "the bar and bullet swap one for one");
        // Leading bold: `Note` moves right by the returning `**`.
        let (revealed, concealed, _) = reveal_columns("**Note:** read this", ("Note", "Note"), true);
        assert_eq!(revealed.unwrap(), concealed.unwrap() + 2);

        // Off, every revealed line starts at the text column.
        for line in ["$$E = mc^2$$", "## $\\alpha$ decay", "**Note:** read this"] {
            let first: String = line.chars().take(2).collect();
            let (revealed, _, margin) = reveal_columns(line, (&first, "zzz"), false);
            assert_eq!(revealed, Some(margin), "{line:?} with stable_gutter off");
        }
    }

    /// Wrap breaks don't follow the gutter shift: a space the concealed math
    /// has and the source lacks (after `\,`) is still a raw break point, so
    /// the revealed first row keeps the bullet and the formula together
    /// instead of leaving the bullet alone on it.
    #[test]
    fn leading_math_keeps_its_raw_wrap_break() {
        let line = "- $abcdefghij\\,$tailtailtail";
        for stable in [true, false] {
            let mut app = app_with(&format!("top\n\n{line}\n"));
            app.config.layout.measure = 16;
            app.config.layout.stable_gutter = stable;
            app.buffer.cursor = Cursor::new(2, 0);
            app.active = crate::render::conceal::ActiveSet { start: 2, end: 2 };
            let all = rows(&render_to(&app, 60, 12));
            let first = all.iter().position(|r| r.trim() == "top").expect("the top line") + 2;
            assert_eq!(all[first].trim(), "- $abcdefghij\\,", "stable_gutter {stable}");
            assert_eq!(all[first + 1].trim(), "$tailtailtail", "stable_gutter {stable}");
        }
    }

    fn set_test_search(app: &mut App, query: &str) {
        let pattern = crate::text::pattern::Pattern::compile(query, false, None).unwrap();
        app.search = Some(crate::app::Search::new(query.into(), false, pattern));
    }

    fn assert_overlay_frame_parity(app: &App) {
        let draw = || {
            let mut term = Terminal::new(TestBackend::new(100, 40)).unwrap();
            term.draw(|f| render(f, app)).unwrap();
            (term.backend().buffer().clone(), term.get_cursor_position().unwrap())
        };
        let windowed = draw();
        let full = FULL_OVERLAY.with(|flag| {
            flag.set(true);
            let result = draw();
            flag.set(false);
            result
        });
        assert_eq!(windowed, full);
    }

    #[test]
    fn search_elsewhere_keeps_the_long_table_row_memo() {
        let table = format!("needle\n\n| col |\n| --- |\n| {} |\n", "a".repeat(200_000));
        let mut app = app_with(&table);
        let mut cache = RenderCache::default();
        cache.sync(&app, 80);
        assert!(matches!(app.blocks.kinds[4], BlockKind::Table));
        let plain = display_line_of(&app, &app, &cache, 4, true, || unreachable!());
        set_test_search(&mut app, "needle");
        let searching = display_line_of(&app, &app, &cache, 4, true, || 0..app.buffer.line_len(4));
        assert!(Rc::ptr_eq(&plain, &searching));
        assert_overlay_frame_parity(&app);

        let mut app = app_with(&format!("first\nneedle {}\n", "a ".repeat(20_000)));
        let mut cache = RenderCache::default();
        cache.sync(&app, 80);
        // Use the real wrapped row's window, whose phase prefix contains the match.
        let top = cache.line_rows(1).0;
        let row = cache.row(top + 1).unwrap();
        assert!((6..PHASE_STEP).contains(&row.start_col));
        let plain = display_line_of(&app, &app, &cache, 1, true, || unreachable!());
        set_test_search(&mut app, "needle");
        let searching = display_line_of(&app, &app, &cache, 1, true, || row.start_col..row.end_col);
        assert!(Rc::ptr_eq(&plain, &searching));
    }

    #[test]
    fn search_skips_the_hidden_url_but_keeps_visible_matches() {
        let text = format!("first\n[ax]({}) ya\n", "a".repeat(200_000));
        let mut app = app_with(&text);
        set_test_search(&mut app, "a");
        assert_overlay_frame_parity(&app);
        let cache = app.cache.borrow();
        assert!(cache.is_concealed(1));
        let entry = cache.entry(1).unwrap();
        let len = entry.cmap.display_len(app.buffer.line_len(1));
        let (has_matches, matches) = app.search_highlights_in(&app, 1, &entry.source, entry.cmap.source_ranges(0..len));
        assert!(has_matches);
        assert_eq!(matches.first(), Some(&(1..2)));
        assert!(matches.iter().all(|m| m.end <= 3 || m.start > 200_000));
        let shown = display_line_of(&app, &app, &cache, 1, true, || 0..len);
        assert_eq!(shown.line.text, "ax ya");
    }

    #[test]
    fn search_draws_the_tail_of_a_long_math_replacement() {
        let text = format!("first\n${}x$ z\nlast", "\\alpha+".repeat(100_000));
        let mut app = app_with(&text);
        app.buffer.cursor = Cursor::new(2, 0);
        app.active = crate::render::conceal::ActiveSet { start: 2, end: 2 };
        set_test_search(&mut app, "z");
        assert_overlay_frame_parity(&app);
        let top = app.layout.pane(app.focus_pane).unwrap().scroll.get();
        let cache = app.cache.borrow();
        assert!(cache.is_concealed(1));
        let row = cache.row(top).unwrap();
        assert_eq!(row.line(), 1);
        assert!(row.start_col > 190_000, "{}", row.start_col);
    }

    #[test]
    fn tab_checkpoints_are_allocated_only_for_a_deep_window_with_tabs() {
        let long = "中x\t  ".repeat(5_000);
        let text = format!("hello\n{long} needle\nlast");
        let mut app = app_with(&text);
        set_test_search(&mut app, "needle");
        let mut cache = RenderCache::default();
        cache.sync(&app, 80);
        let entry = cache.entry(1).unwrap();
        let short = cache.entry(0).unwrap();
        let drawn = display_line_of(&app, &app, &cache, 0, true, || unreachable!());
        assert_eq!(drawn.line.text, "hello");
        assert!(short.shown.tab_phases.get().is_none());
        let end = app.buffer.line_len(1);
        let full = FULL_OVERLAY.with(|flag| {
            flag.set(true);
            let shown = display_line_of(&app, &app, &cache, 1, true, || unreachable!());
            flag.set(false);
            shown
        });
        assert!(entry.shown.tab_phases.get().is_none());
        let tail = display_line_of(&app, &app, &cache, 1, true, || end - 80..end);
        assert_eq!(tail.chars, full.chars[tail.start..]);
        let tab = app.config.editor.tab_width.max(1);
        assert_eq!(tail.row_phase(0, tail.chars.len(), tab) % tab,
            full.row_phase(tail.start, full.chars.len(), tab) % tab);
        let phases = entry.shown.tab_phases.get().unwrap();
        assert_eq!(phases.raw.get().is_some(), !cache.is_concealed(1));
        assert_eq!(phases.concealed.get().is_some(), cache.is_concealed(1));
    }

    /// A long line's drawn form is kept on its cache entry between frames
    /// ([`ShownMemo`]). Each frame must still paint what an empty cache
    /// paints: after an edit inside the line, a resize, the cursor coming onto
    /// the line and leaving it, and a search lighting it up and ending.
    #[test]
    fn a_kept_long_line_paints_what_a_cold_cache_does() {
        use ratatui::crossterm::event::KeyCode;
        let unit = "a *b* `c` ~~d~~ [e](f) **g** $\\alpha^2$ 中e\u{301}\t ";
        let long = unit.repeat(MEMO_BYTES / unit.len() + 1);
        let mut app = app_with(&format!("first\n{long}\nlast\n"));
        let draw = |app: &App, w, h| {
            let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
            term.draw(|f| render(f, app)).unwrap();
            (term.backend().buffer().clone(), term.get_cursor_position().unwrap())
        };
        let check = |app: &App, (w, h): (u16, u16), what: &str| {
            let warm = draw(app, w, h);
            let kept = app.cache.borrow().entry(1).is_some_and(|e| {
                e.shown.concealed.get().is_some() || e.shown.raw.get().is_some()
            });
            *app.cache.borrow_mut() = RenderCache::default();
            let cold = draw(app, w, h);
            assert_eq!(warm, cold, "{what} (cold window)");
            let full = FULL_OVERLAY.with(|flag| {
                flag.set(true);
                let full = draw(app, w, h);
                flag.set(false);
                full
            });
            assert_eq!(warm, full, "{what} (full-line overlays)");
            kept
        };
        let size = (100, 40);
        let _ = render_to(&app, size.0, size.1);
        assert!(check(&app, size, "drawn twice"), "the long line's form is kept");

        // An edit inside it, with the cursor elsewhere, so it stays concealed.
        let _ = render_to(&app, size.0, size.1);
        app.buffer.insert_str(Cursor::new(1, 40), "**new** [x](y) ");
        app.refresh_blocks();
        app.buffer.cursor = Cursor::new(0, 0);
        check(&app, size, "after an edit inside the line");

        let _ = render_to(&app, size.0, size.1);
        check(&app, (60, 30), "after a resize");

        // Onto the line, which shows it raw, and off it again.
        let _ = render_to(&app, size.0, size.1);
        app.buffer.cursor = Cursor::new(1, 3);
        app.active = crate::render::conceal::ActiveSet { start: 1, end: 1 };
        assert!(check(&app, size, "with the cursor on the line"), "the raw form is kept");
        let _ = render_to(&app, size.0, size.1);
        app.buffer.cursor = Cursor::new(2, 0);
        app.active = crate::render::conceal::ActiveSet { start: 2, end: 2 };
        check(&app, size, "with the cursor off it again");

        // Find an occurrence far down the line so the viewport starts amid
        // conceal ops. Navigation reveals the same line and moves the caret.
        let press = |app: &mut App, code| {
            key(app, code);
            app.active = crate::render::conceal::ActiveSet::compute(&app.mode, &app.buffer.cursor, app.anchor);
        };
        let keys = |app: &mut App, text: &str| {
            for ch in text.chars() {
                press(app, KeyCode::Char(ch));
            }
        };
        keys(&mut app, "/g");
        check(&app, size, "typing the search");
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.buffer.cursor.line, 1);
        app.buffer.cursor = Cursor::new(1, app.buffer.line_len(1) / 2);
        press(&mut app, KeyCode::Char('n'));
        let next = app.buffer.cursor;
        check(&app, size, "n deep into the raw line");
        press(&mut app, KeyCode::Char('N'));
        assert!(app.buffer.cursor.col < next.col);
        check(&app, size, "N deep into the raw line");

        press(&mut app, KeyCode::Char('G'));
        let lit = render_to(&app, size.0, size.1);
        let top = app.layout.pane(app.focus_pane).unwrap().scroll.get();
        let top_row = app.cache.borrow().row(top).unwrap();
        assert_eq!(top_row.line(), 1);
        assert!(top_row.start_col > 1000, "the viewport starts deep into the line");
        check(&app, size, "search on the concealed tail");
        for depth in [super::super::theme::ColorDepth::Basic16, super::super::theme::ColorDepth::Indexed256] {
            app.theme.adapt(depth);
            check(&app, size, "indexed colours on the concealed tail");
            pin_theme(&mut app);
        }
        keys(&mut app, ":noh");
        press(&mut app, KeyCode::Enter);
        check(&app, size, "after :noh");
        press(&mut app, KeyCode::Char('n'));
        assert_eq!(app.buffer.cursor.line, 1);
        check(&app, size, "n after :noh");
        press(&mut app, KeyCode::Char('N'));
        check(&app, size, "N after :noh");

        // `:noh` is not a command here, so the search is ended directly, to
        // go back to the kept form.
        press(&mut app, KeyCode::Char('G'));
        let saved = app.search.take();
        let plain = render_to(&app, size.0, size.1);
        let match_bg = app.theme.search_match.to_ratatui();
        assert!(lit.content.iter().any(|cell| cell.bg == match_bg), "the search lit something up");
        assert!(plain.content.iter().all(|cell| cell.bg != match_bg), "clearing search removed its colour");
        check(&app, size, "after clearing search");
        app.search = saved;
        press(&mut app, KeyCode::Char('N'));
        keys(&mut app, "vll");
        check(&app, size, "Visual selection over search");
        press(&mut app, KeyCode::Esc);
        app.focus_region = Some(FocusRegion {
            start: Cursor::new(1, 8800),
            end: Cursor::new(1, 9100),
            revision: app.buffer.revision,
        });
        check(&app, size, "focus dim over search");
        keys(&mut app, ":s/g/G/gc");
        press(&mut app, KeyCode::Enter);
        assert!(app.substitute_highlight(1).is_some());
        check(&app, size, "substitute confirmation");
    }

    #[test]
    fn kept_forms_fit_the_document_budget() {
        use crate::render::conceal::ActiveSet;

        let plain = "p".repeat(96 * 1024);
        let mut app = app_with(&format!("first\n{}", format!("{plain} **bold**\n").repeat(40)));
        app.config.layout.conceal = true;
        let mut cache = RenderCache::default();
        for concealed in [true, false] {
            app.active = if concealed {
                ActiveSet { start: 0, end: 0 }
            } else {
                ActiveSet { start: 1, end: 40 }
            };
            cache.sync(&app, 80);
            for line in 1..=40 {
                assert_eq!(cache.is_concealed(line), concealed);
                let _ = display_line_of(&app, &app, &cache, line, true, || unreachable!());
                assert!(cache.shown_bytes.get() <= SHOWN_BUDGET);
            }
        }
        let first = &cache.entry(1).unwrap().shown;
        assert!(!Rc::ptr_eq(first.raw.get().unwrap(), first.concealed.get().unwrap()));
        assert!(cache.entry(40).unwrap().shown.raw.get().is_none());
        assert!(cache.shown_bytes.get() > SHOWN_BUDGET - 1024 * 1024);
        cache.sync(&app, 81);
        assert_eq!(cache.shown_bytes.get(), 0, "rebuilt entries release the budget");
    }

    #[test]
    fn identical_raw_and_concealed_lines_share_one_kept_form() {
        let prose = "plain prose ";
        let mut app = app_with(&format!("first\n{}\n", prose.repeat(MEMO_BYTES / prose.len() + 1)));
        app.config.layout.conceal = true;
        let mut cache = RenderCache::default();
        cache.sync(&app, 80);
        assert!(cache.is_concealed(1));
        let concealed = display_line_of(&app, &app, &cache, 1, true, || unreachable!());
        let bytes = cache.shown_bytes.get();
        assert!(bytes > 0);

        app.active = crate::render::conceal::ActiveSet { start: 1, end: 1 };
        cache.sync(&app, 80);
        assert!(!cache.is_concealed(1));
        let raw = display_line_of(&app, &app, &cache, 1, true, || unreachable!());
        assert!(Rc::ptr_eq(&raw, &concealed));
        assert_eq!(cache.shown_bytes.get(), bytes);
    }

    /// A warm cache must paint exactly what a cold one paints. This is the
    /// backstop for the whole incremental design: edit, scroll and reveal, then
    /// compare the frame against the same state rendered from an empty cache.
    #[test]
    fn a_warm_cache_paints_what_a_cold_one_does() {
        let mut app = app_with("# Title\n\nsome **bold** prose here\n\n- one\n- two\n\n> quoted\n");
        let _ = render_to(&app, 60, 12);

        // Edit, move, and re-render — the cache follows all of it.
        app.buffer.insert_str(Cursor::new(2, 4), " more");
        app.buffer.insert_str(Cursor::new(4, 0), "- inserted\n");
        app.refresh_blocks();
        app.buffer.cursor = Cursor::new(5, 2);
        app.active = crate::render::conceal::ActiveSet { start: 5, end: 5 };
        let warm = render_to(&app, 60, 12);

        *app.cache.borrow_mut() = RenderCache::default();
        let cold = render_to(&app, 60, 12);
        assert_eq!(warm, cold);
    }

    /// `layout.conceal = false` renders every line raw (the escape hatch).
    #[test]
    fn conceal_disabled_keeps_all_markers() {
        let mut app = app_with("# One\n## Two\n");
        app.config.layout.conceal = false;
        let buf = render_to(&app, 60, 8);
        let joined: String = (0..buf.area().height).map(|y| row_text(&buf, y)).collect();
        assert!(joined.contains("# One"));
        assert!(joined.contains("## Two"), "conceal off: line 1 keeps its ##");
    }

    /// A table row's `|` columns are laid out by its author, not by wrapping —
    /// a row wider than the measure stays one row, clipped at the edge, rather
    /// than breaking onto ragged continuation lines that no longer align.
    #[test]
    fn a_wide_table_row_does_not_wrap() {
        let md = "| Name | Description | Owner |\n|---|---|---|\n| alpha | a long description that will not fit in a narrow measure | bob |\n";
        let app = app_with(md);
        let buf = render_to(&app, 40, 12);
        let text = rows(&buf);
        assert!(
            text.iter().any(|r| r.contains("| alpha | a long description")),
            "the row's start is on screen, unbroken: {text:?}"
        );
        assert!(
            !text.iter().any(|r| r.trim() == "bob |"),
            "the row's tail must not have wrapped onto its own line: {text:?}"
        );
    }

    /// `text_align` shapes how a row sits WITHIN the column — a different axis
    /// from `layout.align`, which places the column itself (untouched here).
    /// The default is `left`: a short row stays flush against the column's
    /// own left edge, exactly where it always drew.
    #[test]
    fn left_is_the_default_and_leaves_a_short_row_flush() {
        let app = app_with("hi\n");
        assert_eq!(app.text_align, TextAlign::Left);
        let drawn = rows(&render_to(&app, 80, 8));
        let row = drawn.iter().find(|r| r.trim() == "hi").expect("hi is on screen");
        let margin_left = (80u16 - app.config.layout.measure) / 2;
        let leading = row.chars().take_while(|c| *c == ' ').count() as u16;
        assert_eq!(leading, margin_left, "flush against the column's left edge");
    }

    /// `Center` centers a short (unwrapped) row inside the measure — the same
    /// offset ratatui's own `Line::centered` would compute, since that is
    /// exactly what draws it.
    #[test]
    fn center_align_centers_a_short_row_in_the_measure() {
        let mut app = app_with("hi\n");
        app.config.layout.measure = 20;
        app.text_align = TextAlign::Center;
        let drawn = rows(&render_to(&app, 80, 8));
        let row = drawn.iter().find(|r| r.trim() == "hi").expect("hi is on screen");
        let margin_left = (80u16 - 20) / 2;
        let leading = row.chars().take_while(|c| *c == ' ').count() as u16;
        assert_eq!(leading, margin_left + 9, "(20/2) - (2/2) columns in from the edge");
    }

    /// `Right` pushes a short row flush against the measure's own right edge.
    #[test]
    fn right_align_pushes_a_short_row_to_the_measures_right_edge() {
        let mut app = app_with("hi\n");
        app.config.layout.measure = 20;
        app.text_align = TextAlign::Right;
        let drawn = rows(&render_to(&app, 80, 8));
        let row = drawn.iter().find(|r| r.trim() == "hi").expect("hi is on screen");
        let margin_left = (80u16 - 20) / 2;
        let leading = row.chars().take_while(|c| *c == ' ').count() as u16;
        assert_eq!(leading, margin_left + 18, "20 - 2 columns in from the edge");
    }

    /// `Justified` stretches every wrapped row of a paragraph to fill the
    /// measure exactly, EXCEPT the paragraph's own last row, which stays
    /// ragged — the one thing that tells "justified" apart from "stretch
    /// every line", and why a reader can still tell where the paragraph ends.
    #[test]
    fn justified_stretches_every_row_but_the_last() {
        let mut app = app_with("aaa bbb ccc ddd\n");
        app.config.layout.measure = 10;
        app.text_align = TextAlign::Justified;
        let drawn = rows(&render_to(&app, 80, 8));
        let margin_left = (80u16 - 10) / 2;
        let pad = " ".repeat(margin_left as usize);

        let first = drawn.iter().find(|r| r.trim_start().starts_with("aaa")).expect("first row");
        assert_eq!(first, &format!("{pad}aaa    bbb"), "stretched flush to the measure");

        let last = drawn.iter().find(|r| r.trim_start().starts_with("ccc")).expect("last row");
        assert_eq!(last, &format!("{pad}ccc ddd"), "the last row stays ragged");
    }

    /// A short paragraph that never wraps has no "last row" distinct from its
    /// only row, so `Justified` leaves it exactly as `Left` would draw it —
    /// there is nothing to stretch it against.
    #[test]
    fn justified_leaves_an_unwrapped_row_ragged() {
        let mut app = app_with("aaa bbb\n");
        app.config.layout.measure = 20;
        app.text_align = TextAlign::Justified;
        let drawn = rows(&render_to(&app, 80, 8));
        let row = drawn.iter().find(|r| r.contains("aaa")).expect("on screen");
        assert!(row.trim_end().ends_with("aaa bbb"), "single space, not stretched: {row:?}");
    }

    /// A fenced code row is code, not prose: `text_align` never touches it,
    /// even set to `Justified`, which would otherwise mangle indentation and
    /// inter-token spacing.
    #[test]
    fn fenced_code_ignores_text_align() {
        let mut app = app_with("```\nfn  x()  {}\n```\n");
        app.config.layout.measure = 40;
        app.text_align = TextAlign::Justified;
        let drawn = rows(&render_to(&app, 80, 8));
        let row = drawn.iter().find(|r| r.contains("fn")).expect("code line on screen");
        assert!(row.contains("fn  x()  {}"), "spacing untouched: {row:?}");
    }

    /// U+2028 and U+2029 sit inside a line, since lines break on `\n` only.
    /// A terminal given one raw may break the row or draw nothing, so
    /// neither may reach a cell.
    fn no_raw_separator(buf: &ratatui::buffer::Buffer) {
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                let s = buf[(x, y)].symbol();
                assert!(
                    !s.contains(['\u{2028}', '\u{2029}']),
                    "a raw separator at ({x}, {y}): {:?}",
                    row_text(buf, y)
                );
            }
        }
    }

    /// An app with the shipped keymap and a file, past the start screen, and
    /// the bottom row of its frame.
    fn keyed_app() -> App {
        let cfg = crate::config::parse("").unwrap();
        let mut app = App::new(cfg, None, None).unwrap();
        app.buffer.insert_str(Cursor::new(0, 0), "some text here\n");
        app.buffer.cursor = Cursor::new(0, 0);
        app
    }

    fn key(app: &mut App, code: ratatui::crossterm::event::KeyCode) {
        use ratatui::crossterm::event::{KeyEvent, KeyModifiers};
        app.on_key(KeyEvent::new(code, KeyModifiers::NONE));
    }

    fn bottom_row(app: &App) -> String {
        let buf = render_to(app, 100, 12);
        row_text(&buf, 11)
    }

    /// Entering Visual shows the status for a moment; the leader in that
    /// moment takes the row for its hints, and the status comes back when
    /// the sequence ends.
    #[test]
    fn a_pending_sequence_shows_its_hints_over_the_status() {
        use ratatui::crossterm::event::KeyCode as K;
        let mut app = keyed_app();
        key(&mut app, K::Char('v'));
        let row = bottom_row(&app);
        assert!(row.contains("words"), "Visual alone shows the status: {row:?}");

        key(&mut app, K::Char(' '));
        let row = bottom_row(&app);
        assert!(row.contains("b bold"), "the leader's Visual hints: {row:?}");
        assert!(!row.contains("words"), "not under the status: {row:?}");

        key(&mut app, K::Esc);
        let row = bottom_row(&app);
        assert!(row.contains("words"), "the status is back: {row:?}");

        // `g` in Visual, the same.
        let mut app = keyed_app();
        key(&mut app, K::Char('v'));
        key(&mut app, K::Char('g'));
        let row = bottom_row(&app);
        assert!(row.contains("b i h k"), "{row:?}");
    }

    /// Leaving Insert shows the status too, and the leader straight after
    /// it shows the Normal hints; an operator, its own.
    #[test]
    fn after_insert_the_leader_still_shows_its_hints() {
        use ratatui::crossterm::event::KeyCode as K;
        let mut app = keyed_app();
        key(&mut app, K::Char('i'));
        key(&mut app, K::Esc);
        assert!(bottom_row(&app).contains("words"), "Esc shows the status");
        key(&mut app, K::Char(' '));
        let row = bottom_row(&app);
        assert!(row.contains("w save"), "{row:?}");
        key(&mut app, K::Esc);
        key(&mut app, K::Char('d'));
        let row = bottom_row(&app);
        assert!(row.contains("a motion"), "{row:?}");
    }

    /// With the hint bar off, a sequence leaves the status where it is.
    #[test]
    fn no_hints_no_takeover() {
        use ratatui::crossterm::event::KeyCode as K;
        let mut app = keyed_app();
        app.config.hints.enabled = false;
        key(&mut app, K::Char('v'));
        key(&mut app, K::Char(' '));
        let row = bottom_row(&app);
        assert!(row.contains("words"), "{row:?}");
    }

    /// Each separator is drawn as one dim `↵`, and the columns after it, the
    /// caret and a click all keep one cell per char.
    #[test]
    fn a_line_separator_draws_as_a_dim_placeholder() {
        let text = "ab\u{2028}cd\u{2029}ef";
        // Line 1 is the active, raw line; line 2 is concealed.
        let mut app = app_with(&format!("top\n{text}\n{text}\n"));
        app.buffer.cursor = Cursor::new(1, 7); // on the `f`
        app.active = crate::render::conceal::ActiveSet { start: 1, end: 1 };
        let mut t = Terminal::new(TestBackend::new(40, 8)).unwrap();
        t.draw(|f| render(f, &app)).unwrap();
        let caret = t.get_cursor_position().unwrap();
        let buf = t.backend().buffer().clone();
        no_raw_separator(&buf);
        assert_eq!(row_text(&buf, caret.y).trim(), "ab\u{21b5}cd\u{21b5}ef");
        assert_eq!(row_text(&buf, caret.y + 1).trim(), "ab\u{21b5}cd\u{21b5}ef", "concealed too");
        assert_eq!(buf[(caret.x, caret.y)].symbol(), "f");
        let at = |s: &str| (0..buf.area.width).find(|x| buf[(*x, caret.y)].symbol() == s).unwrap();
        let mark = at("\u{21b5}");
        assert!(buf[(mark, caret.y)].modifier.contains(Modifier::DIM), "the placeholder is dim");
        assert!(!buf[(at("a"), caret.y)].modifier.contains(Modifier::DIM), "the text is not");
        assert_eq!(at("e"), at("a") + 6, "one cell per char");

        let area = Rect::new(0, 0, 40, 8);
        let click = locate_click(&app, area, at("e"), caret.y).unwrap();
        assert_eq!(click, Cursor::new(1, 6), "a click on the e lands on the e");
        let click = locate_click(&app, area, mark, caret.y).unwrap();
        assert_eq!(click, Cursor::new(1, 2), "a click on the placeholder lands on the separator");
    }

    /// A wrapped line full of separators: every row is free of them, and the
    /// caret sits on the cell drawn for the char under the cursor.
    #[test]
    fn a_wrapped_line_with_separators_keeps_its_caret() {
        let long: String = (0..30).map(|i| format!("w{i:02}\u{2028}x \u{2029}")).collect();
        let mut app = app_with(&format!("intro\n{long}\nafter\n"));
        let len = long.chars().count();
        // Separators mid-row, both kinds, on the first row and a later one. A
        // col that starts a row is left out: the caret shows it at the end of
        // the row above, whatever the char.
        for col in [0, 3, 6, 13, 45, 48, len - 1] {
            app.buffer.cursor = Cursor::new(1, col);
            let mut t = Terminal::new(TestBackend::new(30, 30)).unwrap();
            t.draw(|f| render(f, &app)).unwrap();
            let at = t.get_cursor_position().unwrap();
            let buf = t.backend().buffer();
            no_raw_separator(buf);
            let want = match long.chars().nth(col).unwrap() {
                '\u{2028}' | '\u{2029}' => "\u{21b5}".to_string(),
                c => c.to_string(),
            };
            assert_eq!(buf[(at.x, at.y)].symbol(), want, "col {col}: {:?}", row_text(buf, at.y));
        }
    }

    /// An embedded note's separators are drawn the same way.
    #[test]
    fn an_embed_draws_separators_as_placeholders() {
        let (d, app) = composition("top\n\n![[frag]]\n", "one\u{2028}two\u{2029}three\n");
        let buf = render_to(&app, 80, 24);
        no_raw_separator(&buf);
        let all: String = (0..24).map(|y| row_text(&buf, y)).collect::<Vec<_>>().join("\n");
        assert!(all.contains("one\u{21b5}two\u{21b5}three"), "{all}");
        std::fs::remove_dir_all(&d).ok();
    }

    /// And so is the diff view's text.
    #[test]
    fn the_diff_view_draws_separators_as_placeholders() {
        let mut app = app_with("a\u{2028}b\n");
        app.diff = Some(crate::diff::DiffView::new(
            0,
            "notes.md".into(),
            vec!["a\u{2028}b".into()],
            vec!["a\u{2029}c".into()],
            None,
        ));
        let buf = render_to(&app, 80, 24);
        no_raw_separator(&buf);
        let screen: String = (0..24).map(|y| row_text(&buf, y)).collect::<Vec<_>>().join("\n");
        assert!(screen.contains("a\u{21b5}b") && screen.contains("a\u{21b5}c"), "{screen}");
        let marks: Vec<_> = (0..24)
            .flat_map(|y| (0..80).map(move |x| (x, y)))
            .filter(|p| buf[*p].symbol() == "\u{21b5}")
            .collect();
        assert_eq!(marks.len(), 2);
        assert!(marks.iter().all(|p| buf[*p].modifier.contains(Modifier::DIM)), "dim, as in the editor");
    }

    /// The chrome's split: text either side keeps its style, the stand-in
    /// adds DIM, and text with no separator stays one span.
    #[test]
    fn screen_spans_dims_only_the_stand_in() {
        let bold = Style::default().add_modifier(Modifier::BOLD);
        let spans = screen_spans("a\u{2028}\u{2029}b", bold);
        let texts: Vec<&str> = spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(texts, ["a", "\u{21b5}", "\u{21b5}", "b"]);
        assert_eq!(spans[0].style, bold);
        assert_eq!(spans[1].style, bold.add_modifier(Modifier::DIM));
        assert_eq!(screen_spans("plain", bold).len(), 1);
        assert_eq!(screen_spans("", bold).len(), 1);
    }

    /// The column of the first cell on row `y` that shows `sym`.
    /// `doc` as line 2 under `top`, at `measure` and a tab of 4, with the
    /// cursor at `cursor` (line 0 leaves line 2 concealed). Returns the
    /// buffer, the text column and the screen row of line 2's first row.
    fn shown_at(doc: &str, measure: u16, cursor: Cursor) -> (App, ratatui::buffer::Buffer, u16, u16) {
        let mut app = app_with(&format!("top\n\n{doc}\n"));
        app.config.layout.measure = measure;
        app.config.editor.tab_width = 4;
        app.blocks = BlockCache::build(&app.buffer, app.config.markdown.math, 4);
        app.buffer.cursor = cursor;
        app.active = crate::render::conceal::ActiveSet::compute(&app.mode, &cursor, None);
        let buf = render_to(&app, 60, 16);
        let lay = Layout::compute(&app.config.layout, 60, 16 - STATUS_ROWS, 0);
        (app, buf, lay.margin_left, lay.top + 2)
    }

    /// The rows of line 2 from `shown_at`, from the text column on.
    fn line_rows(buf: &ratatui::buffer::Buffer, margin: u16, y: u16) -> Vec<String> {
        (y..buf.area.height)
            .map(|y| row_text(buf, y).chars().skip(margin as usize).collect::<String>())
            .take_while(|r| !r.trim().is_empty() && !r.contains("i write"))
            .collect()
    }

    /// A hanging indent deeper than the wrapper allows is capped at
    /// `MIN_WRAP_WIDTH` short of the measure, and drawing, the caret and
    /// clicks use the same cap, so no continuation is pushed off the
    /// measure. Concealed and raw, in a quote and outside one.
    #[test]
    fn an_over_deep_hang_is_capped_the_same_for_wrap_and_draw() {
        for (doc, marker) in [
            (">             - abcdefghijklmnop", 16),
            ("             - abcdefghijklmnop", 15),
        ] {
            for cursor in [Cursor::new(0, 0), Cursor::new(2, 0)] {
                let (mut app, buf, margin, y) = shown_at(doc, 16, cursor);
                let rows = line_rows(&buf, margin, y);
                assert_eq!(rows[1..], ["        abcdefgh", "        ijklmnop"], "{doc:?} {cursor:?}: {rows:?}");
                // The `j`: the `i` before it ends a hard break, where the
                // caret is drawn at the end of the row above.
                let i = locate_click(&app, Rect::new(0, 0, 60, 16), margin + 9, y + 2).unwrap();
                assert_eq!(i, Cursor::new(2, marker + 9), "{doc:?} {cursor:?}");
                app.buffer.cursor = i;
                app.active = crate::render::conceal::ActiveSet::compute(&app.mode, &i, None);
                let mut terminal = Terminal::new(TestBackend::new(60, 16)).unwrap();
                terminal.draw(|f| render(f, &app)).unwrap();
                assert_eq!(terminal.get_cursor_position().unwrap(), Position::new(margin + 9, y + 2), "{doc:?}");
            }
        }
    }

    /// Revealing a compact quote keeps the break the bars' trailing space
    /// gives the concealed line, so a click on a concealed continuation
    /// puts the caret on the same cell once the line is raw.
    #[test]
    fn revealing_a_compact_quote_keeps_its_wrap_break() {
        for (doc, body) in [(">>abcdefghijklmn", 2), ("> > abcdefghijklmn", 4), ("> >abcdefghijklmn", 3)] {
            let (app, buf, margin, y) = shown_at(doc, 16, Cursor::new(0, 0));
            let concealed = line_rows(&buf, margin, y);
            assert_eq!(concealed, ["▎ ▎", "abcdefghijklmn"], "{doc:?}");
            let c = locate_click(&app, Rect::new(0, 0, 60, 16), margin + 2, y + 1).unwrap();
            assert_eq!(c, Cursor::new(2, body + 2), "{doc:?}");

            let (app, buf, margin, y) = shown_at(doc, 16, c);
            let raw = line_rows(&buf, margin, y);
            assert_eq!(raw[1], "abcdefghijklmn", "{doc:?}: {raw:?}");
            assert_eq!(raw.len(), 2, "{doc:?}: {raw:?}");
            let mut terminal = Terminal::new(TestBackend::new(60, 16)).unwrap();
            terminal.draw(|f| render(f, &app)).unwrap();
            assert_eq!(terminal.get_cursor_position().unwrap(), Position::new(margin + 2, y + 1), "{doc:?}");
        }
    }

    /// A tab between a list marker and its text is part of the hanging
    /// indent, drawn and measured as the cells to its stop, in a quote and
    /// outside one, concealed and raw.
    #[test]
    fn a_tab_after_the_marker_counts_in_the_hanging_indent() {
        for doc in ["> -\tword word word word word word", "-\tword word word word word word"] {
            for cursor in [Cursor::new(0, 0), Cursor::new(2, 0)] {
                let (app, buf, margin, y) = shown_at(doc, 16, cursor);
                let rows = line_rows(&buf, margin, y);
                let col = |r: &String| r.chars().position(|c| c == 'w');
                let body = col(&rows[0]).unwrap();
                assert!(rows.len() > 2, "{doc:?}: {rows:?}");
                for r in &rows[1..] {
                    assert_eq!(col(r), Some(body), "{doc:?} {cursor:?}: {rows:?}");
                }
                // A click on the second row's first letter lands on it.
                let start = doc.find('w').unwrap();
                let second = start + rows[0].chars().count() - body + 1;
                let x = margin + body as u16;
                assert_eq!(locate_click(&app, Rect::new(0, 0, 60, 16), x, y + 1), Some(Cursor::new(2, second)));
            }
        }
    }

    fn cell_of(buf: &ratatui::buffer::Buffer, y: u16, sym: &str) -> u16 {
        (0..buf.area.width)
            .find(|&x| buf[(x, y)].symbol() == sym)
            .unwrap_or_else(|| panic!("{sym:?} not on row {y}: {:?}", row_text(buf, y)))
    }

    fn no_raw_tab(buf: &ratatui::buffer::Buffer) {
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                assert!(!buf[(x, y)].symbol().contains('\t'), "a raw tab at ({x}, {y})");
            }
        }
    }

    /// A tab draws as the blank cells to its next stop, a multiple of
    /// `tab_width` from the line's start, as Neovim's `tabstop`: on the raw
    /// cursor line and on a concealed one alike, and the caret on each char
    /// sits on the cell drawn for it: on a tab, in Normal mode, its last
    /// cell, the one before the next char. The cells are Neovim's
    /// (`virtcol`, `wincol()`) for each width.
    #[test]
    fn a_tab_draws_to_its_stop() {
        // tab_width, then the cells of `b` and `c` in `a\tb\tc`.
        for (tw, b, c) in [(1u16, 2u16, 4u16), (2, 2, 4), (4, 4, 8), (8, 8, 16)] {
            let mut app = app_with("a\tb\tc\na\tb\tc\n");
            app.config.editor.tab_width = tw as usize;
            app.refresh_blocks();
            // The char whose cell the caret is on, less `back` cells.
            for (col, sym, back) in [(0, "a", 0), (1, "b", 1), (2, "b", 0), (3, "c", 1), (4, "c", 0)] {
                app.buffer.cursor = Cursor::new(0, col);
                let mut t = Terminal::new(TestBackend::new(40, 6)).unwrap();
                t.draw(|f| render(f, &app)).unwrap();
                let caret = t.get_cursor_position().unwrap();
                let buf = t.backend().buffer().clone();
                no_raw_tab(&buf);
                for y in [caret.y, caret.y + 1] {
                    let a = cell_of(&buf, y, "a");
                    assert_eq!(cell_of(&buf, y, "b"), a + b, "tab_width {tw}, row {y}");
                    assert_eq!(cell_of(&buf, y, "c"), a + c, "tab_width {tw}, row {y}");
                    for x in a + 1..a + b {
                        assert_eq!(buf[(x, y)].symbol(), " ", "tab_width {tw}: the tab's cells are blank");
                    }
                }
                assert_eq!(caret.x, cell_of(&buf, caret.y, sym) - back, "tab_width {tw}, col {col}");
            }
        }
    }

    /// The cell after a tab, as Neovim draws it at `tabstop` 4 (`virtcol`):
    /// mid-line, after a full stop's worth, after a wide char, and at 1, 2
    /// and 8.
    #[test]
    fn a_tab_reaches_the_cell_neovim_draws_after_it() {
        for (text, sym, tw, want) in [
            ("a\tb", "b", 4, 4),
            ("abcd\te", "e", 4, 8),
            ("\u{732b}\tx", "x", 4, 4),
            ("\u{732b}\tx", "x", 1, 3),
            ("\u{732b}\tx", "x", 2, 4),
            ("\u{732b}\tx", "x", 8, 8),
            ("abcd\te", "e", 1, 5),
            ("abcd\te", "e", 2, 6),
            ("abcd\te", "e", 8, 8),
            ("x\tyz", "y", 2, 2),
        ] {
            for line in [0, 1] {
                // Line 0 is the cursor's, raw; line 1 is concealed.
                let mut app = app_with(&format!("{text}\n{text}\n"));
                app.config.editor.tab_width = tw;
                app.refresh_blocks();
                let buf = render_to(&app, 40, 6);
                no_raw_tab(&buf);
                let y = (0..buf.area.height).filter(|&y| row_text(&buf, y).contains(sym)).nth(line).unwrap();
                let first = row_text(&buf, y).trim_start().chars().next().unwrap().to_string();
                let x0 = cell_of(&buf, y, &first);
                assert_eq!(cell_of(&buf, y, sym) - x0, want, "{text:?} at {tw}, line {line}");
            }
        }
    }

    /// A tab that ends on the row's last cell ends the row, and the next
    /// char starts the next one at its first cell, as Neovim draws it; a
    /// tab past the edge goes down with the word before it, never split.
    #[test]
    fn a_tab_at_the_wrap_width() {
        let wrap = |text: &str, measure| crate::render::layout::wrap_line(text, measure, 4);
        // `abcd` and the tab reach cell 8 exactly.
        assert_eq!(wrap("abcd\tefgh", 8), [(0, 5), (5, 9)]);
        // `abcdef` and its tab to 8 also fit; at 7 the tab would end past
        // the edge, so it starts the next row, still 2 cells, `x` at 2.
        assert_eq!(wrap("abcdef\tx", 8), [(0, 7), (7, 8)]);
        assert_eq!(wrap("abcdef\tx", 7), [(0, 6), (6, 8)]);
        // With a space before, the word goes down with it.
        assert_eq!(wrap("ab cdef\tx", 7), [(0, 3), (3, 9)]);
        // A row starting mid-line counts its stops from the line's start:
        // `cdef` is at cells 3..7, its tab one cell to 8.
        let chars: Vec<char> = "ab cdef\tx".chars().collect();
        assert_eq!(crate::render::layout::text_width_from("cdef\tx", crate::render::layout::phase(&chars, 3, 4), 4), 6);

        // And on screen: the row breaks after the tab, the next starts with `efgh`.
        let mut app = app_with("top\nabcd\tefgh\n");
        app.config.layout.measure = 8;
        let buf = render_to(&app, 30, 8);
        no_raw_tab(&buf);
        let y = (0..buf.area.height).find(|&y| row_text(&buf, y).contains("abcd")).unwrap();
        assert!(row_text(&buf, y + 1).trim_start().starts_with("efgh"), "{:?}", row_text(&buf, y + 1));
        assert_eq!(cell_of(&buf, y + 1, "e"), cell_of(&buf, y, "a"));
    }

    /// The first char of a continuation row has its caret there, at the
    /// row's first cell, not past the end of the row above: after a tab that
    /// ends on the row's last cell, and after a space a row broke at. The
    /// end of the line, where Insert and append put the cursor, stays on the
    /// last row, past its last char.
    #[test]
    fn the_caret_on_a_continuation_rows_first_char_is_on_that_row() {
        // The line, measure, cursor col, then the caret's row of the line
        // and its cell from the row's first.
        for (text, measure, col, row, x) in [
            ("abcdef\tx", 8u16, 7usize, 1u16, 0u16),
            ("abcdef\tx", 8, 8, 1, 1),
            ("abcd\tefgh", 8, 5, 1, 0),
            ("abcdefghijklmno pq rs", 16, 16, 1, 0),
            ("abcdefghijklmno pq rs", 16, 15, 0, 15),
            ("abcdef\t", 8, 7, 0, 8),
            ("abcdefgh", 8, 8, 0, 8),
        ] {
            let mut app = app_with(&format!("top\n{text}\n"));
            app.config.layout.measure = measure;
            app.config.editor.tab_width = 4;
            app.refresh_blocks();
            app.mode = Mode::Insert;
            app.buffer.cursor = Cursor::new(1, col);
            let mut t = Terminal::new(TestBackend::new(40, 8)).unwrap();
            t.draw(|f| render(f, &app)).unwrap();
            let caret = t.get_cursor_position().unwrap();
            let buf = t.backend().buffer().clone();
            let y0 = (0..buf.area.height).find(|&y| row_text(&buf, y).contains("abcd")).unwrap();
            let x0 = cell_of(&buf, y0, "a");
            assert_eq!((caret.y - y0, caret.x - x0), (row, x), "{text:?} col {col}");
        }
    }

    /// A tab-indented list draws as deep as it nests, with its guides on the
    /// cells a space-indented one puts them on, and wraps under its text.
    #[test]
    fn a_tab_indented_list_draws_nested_with_its_guides() {
        let tabbed = "top\n- a\n\t- b\n\t\t- c\n";
        let spaced = "top\n- a\n    - b\n        - c\n";
        let draw = |text: &str| {
            let app = app_with(text);
            let buf = render_to(&app, 40, 8);
            (0..buf.area.height).map(|y| row_text(&buf, y)).collect::<Vec<_>>()
        };
        let rows = draw(tabbed);
        assert_eq!(rows, draw(spaced), "tabs draw as the spaces they count as");
        let b = rows.iter().find(|r| r.ends_with(" b")).unwrap().trim_start().to_string();
        let c = rows.iter().find(|r| r.ends_with(" c")).unwrap().trim_start().to_string();
        assert_eq!(b, "\u{2502}   \u{25e6} b", "a guide, then the bullet 4 cells in");
        assert_eq!(c, "\u{2502}   \u{2502}   \u{2022} c");

        // A wrapped item hangs under its text, guides or not.
        let long = "bbbb cccc dddd eeee ffff gggg hhhh iiii jjjj";
        for text in [format!("top\n- a\n\t- {long}\n"), format!("top\n- a\n    - {long}\n")] {
            let mut app = app_with(&text);
            app.config.layout.measure = 30;
            let buf = render_to(&app, 40, 10);
            let first = (0..buf.area.height).find(|&y| row_text(&buf, y).contains("bbbb")).unwrap();
            let lead = |y: u16| {
                let row = row_text(&buf, y);
                row.chars().count() - row.trim_start().chars().count()
            };
            let at_b = {
                let row = row_text(&buf, first);
                row[..row.find("bbbb").unwrap()].chars().count()
            };
            assert_eq!(lead(first + 1), at_b, "{text:?}: {:?}", row_text(&buf, first + 1));
        }
    }

    /// A long line with tabs wraps by cells: no row runs past the measure,
    /// and no row is drawn with a raw tab.
    #[test]
    fn a_line_with_tabs_wraps_by_cells() {
        let long: String = (0..12).map(|i| format!("w{i:02}\tx ")).collect();
        let mut app = app_with(&format!("top\n{long}\n"));
        app.config.layout.measure = 24;
        app.config.editor.tab_width = 4;
        let buf = render_to(&app, 40, 20);
        no_raw_tab(&buf);
        let rows: Vec<String> = (0..buf.area.height).map(|y| row_text(&buf, y)).filter(|r| r.contains("w0") || r.contains("w1")).collect();
        assert!(rows.len() > 2, "{rows:?}");
        let left = rows.iter().map(|r| r.find('w').unwrap()).min().unwrap();
        for r in &rows {
            // Past the text, the scroll hint.
            let used = r.trim_end_matches(['\u{2590}', ' ']).chars().count() - left;
            assert!(used <= 24, "{used} cells: {r:?}");
        }
        // Each tab reaches its stop, counted from the line's start through
        // every row: `w00` ends at cell 3, its tab is one cell; `w01` ends
        // at 9, its tab three. Each drawn row is the layout's row with its
        // tabs as those cells.
        let chars: Vec<char> = long.chars().collect();
        let want: Vec<String> = crate::render::layout::wrap_chars(&chars, 24, 4)
            .into_iter()
            .map(|(a, b)| {
                let row: String = chars[a..b].iter().collect();
                expand_tabs(&row, phase(&chars, a, 4), 4).trim_end().to_string()
            })
            .collect();
        let got: Vec<String> = rows
            .iter()
            .map(|r| r.trim_end_matches(['\u{2590}', ' ']).chars().skip(left).collect())
            .collect();
        assert_eq!(got, want);
        assert!(want[0].starts_with("w00 x w01   x "), "{want:?}");
        // The layout agrees: every row fits the measure in cells, counted
        // from where it starts on the line.
        let chars: Vec<char> = long.chars().collect();
        for (a, b) in crate::render::layout::wrap_chars(&chars, 24, 4) {
            let row: String = chars[a..b].iter().collect();
            let at = crate::render::layout::phase(&chars, a, 4);
            assert!(crate::render::layout::text_width_from(&row, at, 4) <= 24, "{row:?}");
        }
    }

    /// A click on any cell of a tab lands on the tab, on a raw line and on a
    /// concealed one; a click on the char after it lands there.
    #[test]
    fn a_click_on_any_cell_of_a_tab_lands_on_the_tab() {
        for tw in [1u16, 2, 4, 8] {
            // `x` takes cell 0, so the tab reaches the first stop past it.
            let cells = if tw == 1 { 1 } else { tw - 1 };
            // Line 0 is the cursor's, raw; line 1 is concealed, its `**` hidden.
            let mut app = app_with("x\tyz\n**b**\tyz\n");
            app.config.editor.tab_width = tw as usize;
            app.refresh_blocks();
            app.buffer.cursor = Cursor::new(0, 0);
            let area = Rect::new(0, 0, 40, 6);
            let buf = render_to(&app, 40, 6);
            for (line, first, tab_col) in [(0usize, "x", 1usize), (1, "b", 5)] {
                let y = (0..buf.area.height).find(|&y| row_text(&buf, y).contains(first)).unwrap();
                let x0 = cell_of(&buf, y, first);
                for x in x0 + 1..x0 + 1 + cells {
                    assert_eq!(
                        locate_click(&app, area, x, y),
                        Some(Cursor::new(line, tab_col)),
                        "tab_width {tw}, line {line}, cell {}",
                        x - x0
                    );
                }
                assert_eq!(cell_of(&buf, y, "y"), x0 + 1 + cells, "tab_width {tw}");
                assert_eq!(locate_click(&app, area, x0 + 1 + cells, y), Some(Cursor::new(line, tab_col + 1)), "the y");
                assert_eq!(locate_click(&app, area, x0 + 2 + cells, y), Some(Cursor::new(line, tab_col + 2)), "the z");
            }
        }
    }

    /// A selection over a tab covers every cell of it.
    #[test]
    fn a_selection_over_a_tab_covers_its_cells() {
        let mut app = app_with("a\tb\tc\n");
        app.config.editor.tab_width = 4;
        app.mode = Mode::Visual;
        app.anchor = Some(Cursor::new(0, 1));
        app.buffer.cursor = Cursor::new(0, 2);
        let buf = render_to(&app, 40, 4);
        let y = (0..buf.area.height).find(|&y| row_text(&buf, y).contains('a')).unwrap();
        let a = cell_of(&buf, y, "a");
        let sel = app.theme.selection.to_ratatui();
        assert_ne!(buf[(a, y)].bg, sel, "`a` is not selected");
        // The tab runs from cell 1 to its stop at 4, where `b` is.
        for x in a + 1..=a + 4 {
            assert_eq!(buf[(x, y)].bg, sel, "cell {} of the tab and the b", x - a);
        }
        assert_ne!(buf[(a + 5, y)].bg, sel, "the second tab is not");
    }

    /// Justified text measures a tab as its cells: a click lands where the
    /// stretched row drew the char.
    #[test]
    fn a_click_in_a_justified_row_with_a_tab_lands_on_its_char() {
        let long = "a\tbb cc dd ee ff gg hh ii jj kk ll mm nn oo pp qq rr ss";
        let mut app = app_with(&format!("{long}\ntop\n"));
        app.text_align = crate::render::align::TextAlign::Justified;
        app.config.layout.measure = 24;
        app.buffer.cursor = Cursor::new(1, 0);
        let area = Rect::new(0, 0, 40, 20);
        let buf = render_to(&app, 40, 20);
        no_raw_tab(&buf);
        let y = (0..buf.area.height).find(|&y| row_text(&buf, y).contains("bb")).unwrap();
        let row = row_text(&buf, y);
        for (word, col) in [("bb", 2usize), ("cc", 5), ("dd", 8)] {
            let x = row[..row.find(word).unwrap()].chars().count() as u16;
            assert_eq!(locate_click(&app, area, x, y), Some(Cursor::new(0, col)), "{word}: {row:?}");
        }
    }
}
