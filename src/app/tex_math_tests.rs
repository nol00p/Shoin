//! `.tex` buffers, phase 2 (`local/tex-spec.md`, rule 6): TeX display math
//! drawn as Markdown's `$$` blocks are, off the cursor, and shown as source
//! under it, with `layout.conceal` the one switch.

use super::*;
use crate::render::markdown::block::BlockCache;
use crate::test_support::app_with;
use crate::text::buffer::Syntax;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};

/// Lines 2..=4 are a `\[` block, 6..=8 an `equation`, 10..=13 an `align`.
const DOC: &str = "intro\n\n\\[\n\\frac{a}{b}\n\\]\nmid\n\\begin{equation}\nE = mc^2 \\label{eq:e}\n\\end{equation}\ntext\n\\begin{align}\na &= b \\tag{7} \\\\\nc &= d \\nonumber\n\\end{align}\nafter\n";

/// An app editing `text` as a TeX buffer, concealment on (the default).
fn tex_app(text: &str) -> App {
    let mut app = app_with(text);
    app.buffer.syntax = Syntax::Tex;
    app.blocks = BlockCache::build(&app.buffer, app.config.markdown.math, app.config.editor.tab_width);
    app.sync_after_input();
    app
}

fn feed(app: &mut App, keys: &str) {
    for c in keys.chars() {
        app.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        app.sync_after_input();
    }
}

fn cmd(app: &mut App, line: &str) {
    for c in line.chars() {
        app.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    }
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    app.sync_after_input();
}

fn click(app: &mut App, col: u16, row: u16) {
    for kind in [MouseEventKind::Down(MouseButton::Left), MouseEventKind::Up(MouseButton::Left)] {
        app.on_mouse(MouseEvent { kind, column: col, row, modifiers: KeyModifiers::NONE });
        app.sync_after_input();
    }
}

/// Draw `app` into a `w`×`h` terminal and return its rows as text.
fn screen_of(app: &mut App, w: u16, h: u16) -> Vec<String> {
    app.refresh_blocks();
    let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, h)).unwrap();
    t.draw(|f| crate::render::frame::render(f, app)).unwrap();
    let buf = t.backend().buffer().clone();
    (0..h)
        .map(|y| (0..w).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>().trim_end().to_string())
        .collect()
}

/// The rows the layout of the block opened at `line` draws this frame.
fn math_rows(app: &App, line: usize) -> Vec<String> {
    let cache = app.cache.borrow();
    (0..).map_while(|i| cache.math_row(line, i).map(|(_, s)| s.to_string())).collect()
}

fn active(app: &App) -> (usize, usize) {
    (app.active.start, app.active.end)
}

/// Each block draws its layout on its opening line and its other lines take
/// no rows; the delimiters, `\label`, `\tag` and `\nonumber` are not drawn.
#[test]
fn tex_display_blocks_lay_out_off_the_cursor() {
    let mut app = tex_app(DOC);
    let screen = screen_of(&mut app, 60, 30).join("\n");
    for (open, close) in [(2, 4), (6, 8), (10, 13)] {
        let rows = math_rows(&app, open);
        assert!(!rows.is_empty(), "block at {open} laid out:\n{screen}");
        let cache = app.cache.borrow();
        for line in open + 1..=close {
            assert_eq!(cache.hidden().shown(line), open, "line {line} takes no rows");
        }
    }
    for gone in ["\\[", "\\]", "\\begin", "\\end", "\\label", "eq:e", "\\tag", "(7)", "\\nonumber", "&="] {
        assert!(!screen.contains(gone), "{gone:?} drawn:\n{screen}");
    }
    for drawn in ["a", "─", "E = mc²", "a = b", "c = d", "intro", "mid", "text", "after"] {
        assert!(screen.contains(drawn), "{drawn:?} not drawn:\n{screen}");
    }
}

/// The cursor on any line of a block, or a selection touching it, shows all
/// of its source; read-only mode shows the layout wherever the cursor is.
#[test]
fn a_cursor_or_selection_in_a_tex_block_reveals_all_of_it() {
    for line in 10..=13 {
        let mut app = tex_app(DOC);
        app.buffer.cursor = Cursor::new(line, 0);
        app.sync_after_input();
        assert_eq!(active(&app), (10, 13), "cursor on {line}");
        let screen = screen_of(&mut app, 60, 30).join("\n");
        assert!(math_rows(&app, 10).is_empty(), "raw while the cursor is on {line}");
        assert!(screen.contains("a &= b \\tag{7} \\\\"), "{screen}");
        assert!(!math_rows(&app, 2).is_empty(), "the other blocks stay drawn");
    }
    let mut app = tex_app(DOC);
    app.buffer.cursor = Cursor::new(5, 0);
    app.sync_after_input();
    feed(&mut app, "Vj");
    assert_eq!(active(&app), (5, 8));
    let mut app = tex_app(DOC);
    app.buffer.cursor = Cursor::new(3, 0);
    app.set_view(true);
    screen_of(&mut app, 60, 30);
    assert!(!math_rows(&app, 2).is_empty());
}

/// `j` steps onto the opening line and through the block's lines, `k` from
/// below onto its closing line; a search hit inside reveals it.
#[test]
fn j_k_and_search_step_into_a_tex_block() {
    let mut app = tex_app(DOC);
    app.buffer.cursor = Cursor::new(1, 0);
    app.sync_after_input();
    feed(&mut app, "j");
    assert_eq!((app.buffer.cursor.line, active(&app)), (2, (2, 4)));
    feed(&mut app, "jjj");
    assert_eq!((app.buffer.cursor.line, active(&app)), (5, (5, 5)));

    let mut app = tex_app(DOC);
    app.buffer.cursor = Cursor::new(14, 0);
    app.sync_after_input();
    feed(&mut app, "k");
    assert_eq!((app.buffer.cursor.line, active(&app)), (13, (10, 13)));

    let mut app = tex_app(DOC);
    cmd(&mut app, "/mc\\^2");
    assert_eq!((app.buffer.cursor.line, active(&app)), (7, (6, 8)));
    feed(&mut app, "G");
    assert_eq!(app.active.start, app.active.end, "away again");
}

/// A click on a row of a layout puts the cursor on the block's opening line,
/// which shows its source.
#[test]
fn a_click_on_a_tex_layout_lands_on_the_opening_line() {
    let mut app = tex_app(DOC);
    app.term_size = (60, 30);
    app.buffer.cursor = Cursor::new(14, 0);
    app.sync_after_input();
    let screen = screen_of(&mut app, 60, 30);
    let last = math_rows(&app, 6).last().unwrap().trim().to_string();
    let y = screen.iter().position(|r| r.contains(&last)).expect("the layout is on screen");
    let x = screen[y].find(&last).unwrap() as u16;
    click(&mut app, x, y as u16);
    assert_eq!(app.buffer.cursor, Cursor::new(6, 0));
    assert_eq!(active(&app), (6, 8));
}

/// Concealment off shows every line as written, and the cursor's set is its
/// own line; `[markdown] math` does not apply to TeX.
#[test]
fn conceal_off_shows_tex_math_raw_and_markdown_math_off_does_not() {
    let mut app = tex_app(DOC);
    cmd(&mut app, ":set conceal off");
    assert!(!app.config.layout.conceal);
    app.buffer.cursor = Cursor::new(3, 0);
    app.sync_after_input();
    assert_eq!(active(&app), (3, 3), "nothing to widen for");
    let screen = screen_of(&mut app, 60, 30).join("\n");
    assert!(math_rows(&app, 2).is_empty());
    assert!(screen.contains("\\frac{a}{b}") && screen.contains("\\label{eq:e}"), "{screen}");
    cmd(&mut app, ":set conceal on");
    screen_of(&mut app, 60, 30);
    assert!(!math_rows(&app, 6).is_empty(), "drawn again");

    let mut app = tex_app(DOC);
    app.config.markdown.math = false;
    app.refresh_blocks();
    screen_of(&mut app, 60, 30);
    assert!(!math_rows(&app, 2).is_empty(), "TeX math is drawn whatever `[markdown] math` says");
}

/// What does not read as one block is shown as its source: an unclosed
/// region (to the end of the file), a block with text after its closer, a
/// block too wide for the measure, and a region opened mid-line.
#[test]
fn what_does_not_lay_out_stays_raw() {
    let mut app = tex_app("intro\n\\[\nx^2\n\nmore text\n");
    let screen = screen_of(&mut app, 60, 20).join("\n");
    assert!(math_rows(&app, 1).is_empty());
    assert!(app.cache.borrow().hidden().ranges().is_empty());
    assert!(screen.contains("\\[") && screen.contains("more text"), "{screen}");

    let mut app = tex_app("intro\n\\[\nx^2\n\\] and so\nend\n");
    screen_of(&mut app, 60, 20);
    assert!(math_rows(&app, 1).is_empty(), "text after the closer");

    let wide = (0..30).map(|i| format!("a_{i}")).collect::<Vec<_>>().join(" + ");
    let mut app = tex_app(&format!("intro\n\\[\n{wide}\n\\]\nafter\n"));
    let screen = screen_of(&mut app, 40, 20).join("\n");
    assert!(math_rows(&app, 1).is_empty(), "too wide");
    assert!(screen.contains("a_0 +"), "shown as written:\n{screen}");

    let mut app = tex_app("intro\nsee \\[\nx^2\n\\]\nafter\n");
    let screen = screen_of(&mut app, 60, 20).join("\n");
    assert!(app.cache.borrow().hidden().ranges().is_empty());
    assert!(screen.contains("x^2"), "{screen}");
}

/// Nothing is math in verbatim, and no other Markdown appears with the math.
#[test]
fn verbatim_and_markdown_stay_raw_beside_drawn_math() {
    let text = "\\begin{verbatim}\n\\[\nx^2\n\\]\n\\end{verbatim}\n# not a heading **x**\n\\[ y^2 \\]\nend\n";
    let mut app = tex_app(text);
    app.buffer.cursor = Cursor::new(7, 0);
    app.sync_after_input();
    let screen = screen_of(&mut app, 60, 20).join("\n");
    assert!(screen.contains("x^2") && screen.contains("# not a heading **x**"), "{screen}");
    assert!(math_rows(&app, 1).is_empty());
    assert_eq!(math_rows(&app, 6), ["y²"]);
}

/// `--render` and styled `-p` print the layouts, with no line raw.
#[test]
fn render_prints_tex_layouts() {
    let mut app = tex_app(DOC);
    app.buffer.cursor = Cursor::new(3, 0);
    app.sync_after_input();
    let page = crate::render::print::styled(&mut app, 60);
    let plain: String = {
        let mut out = String::new();
        let mut esc = false;
        for c in page.chars() {
            match (esc, c) {
                (false, '\x1b') => esc = true,
                (false, c) => out.push(c),
                (true, c) if c.is_ascii_alphabetic() => esc = false,
                _ => {}
            }
        }
        out
    };
    assert!(!plain.contains("\\frac") && !plain.contains("\\label"), "{plain}");
    assert!(plain.contains("E = mc²") && plain.contains("a = b"), "{plain}");
}

/// Edits in and around TeX blocks keep the render cache as a fresh one
/// builds it: styling, concealed text and the row index.
#[test]
fn a_kept_cache_matches_a_fresh_one_after_tex_edits() {
    let mut app = tex_app(DOC);
    screen_of(&mut app, 60, 30);
    for keys in ["5Go\\[\x1b", "jox^2\x1b", "jo\\]\x1b", "2Gdd", "12GA + z\x1b", "uu", "Gp"] {
        for c in keys.chars() {
            let code = if c == '\x1b' { KeyCode::Esc } else { KeyCode::Char(c) };
            app.on_key(KeyEvent::new(code, KeyModifiers::NONE));
            app.sync_after_input();
        }
        screen_of(&mut app, 60, 30);
        app.refresh_blocks();
        let mut cache = app.cache.borrow_mut();
        let measure = cache.measure();
        cache.sync(&app, measure);
        let mut fresh = crate::render::cache::RenderCache::default();
        fresh.sync(&app, measure);
        assert_eq!(cache.total_rows(), fresh.total_rows(), "after {keys:?}");
        for line in 0..app.buffer.line_count() {
            let (k, f) = (cache.entry(line).unwrap(), fresh.entry(line).unwrap());
            assert_eq!((&k.styled, &k.block), (&f.styled, &f.block), "line {line} after {keys:?}");
            assert_eq!(cache.line_rows(line), fresh.line_rows(line), "line {line} after {keys:?}");
            let (mk, mf) = ((0..).map_while(|i| cache.math_row(line, i)).count(), (0..).map_while(|i| fresh.math_row(line, i)).count());
            assert_eq!(mk, mf, "line {line} layout after {keys:?}");
        }
    }
}

/// Inline math, `$…$`, `\(…\)` and a display opener after text, is drawn
/// off the cursor's line and shown as TeX on it; nothing in a comment or
/// verbatim, and `\$` is a dollar sign.
#[test]
fn inline_tex_math_is_drawn_off_the_cursor() {
    let text = "top\nso $\\alpha^2$ and \\(\\beta\\) and see \\[x_1\\] here\ncost \\$5 % $\\gamma$\n\\verb|$\\delta$|\nend\n";
    let mut app = tex_app(text);
    let screen = screen_of(&mut app, 60, 20).join("\n");
    assert!(screen.contains("so α² and β and see x₁ here"), "{screen}");
    assert!(screen.contains("cost \\$5 % $\\gamma$") && screen.contains("\\verb|$\\delta$|"), "{screen}");

    feed(&mut app, "j");
    let screen = screen_of(&mut app, 60, 20).join("\n");
    assert!(screen.contains("so $\\alpha^2$ and \\(\\beta\\) and see \\[x_1\\] here"), "raw on the cursor:\n{screen}");
    cmd(&mut app, ":set conceal off");
    feed(&mut app, "j");
    let screen = screen_of(&mut app, 60, 20).join("\n");
    assert!(screen.contains("so $\\alpha^2$"), "conceal off:\n{screen}");
}

/// A small paper: inline math, `\[…\]`, `equation` and `align` with
/// `\label` and `\tag`, drawn as one frame.
#[test]
fn a_small_paper_is_drawn() {
    let paper = "\\section{Results}\nThe energy is $E = mc^2$. % note\n\\[\n  \\int_0^1 x^2 \\, dx = \\frac{1}{3}\n\\]\n\\begin{equation}\n  \\sum_{i=1}^{n} i = \\frac{n(n+1)}{2} \\label{eq:sum}\n\\end{equation}\n\\begin{align}\n  a &= b + c \\tag{1} \\\\\n  d &= \\alpha \\beta \\nonumber\n\\end{align}\nDone.\n";
    let mut app = tex_app(paper);
    app.buffer.cursor = Cursor::new(13, 0);
    app.sync_after_input();
    let rows = screen_of(&mut app, 60, 24);
    let body: Vec<&str> = rows.iter().map(|r| r.trim()).filter(|r| !r.is_empty() && !r.contains("help")).collect();
    assert_eq!(
        body,
        [
            "\\section{Results}",
            "The energy is E = mc². % note",
            "¹        1",
            "∫ x² dx = ─",
            "₀        3",
            "n      n(n + 1)",
            "∑  i = ────────",
            "i=1        2",
            "a = b + c",
            "d = αβ",
            "Done.",
        ],
        "{rows:#?}"
    );
}

/// A line that starts with display math and has text after its closer is
/// shown as TeX, inline math on it included; so is the text after a block's
/// closer.
#[test]
fn a_leading_display_line_with_text_after_it_stays_raw() {
    let mut app = tex_app("top\n\\[x^2\\] and $\\alpha$\n\\[\ny\n\\] then $\\beta$\nso $\\gamma$\n");
    let screen = screen_of(&mut app, 60, 20).join("\n");
    assert!(screen.contains("\\[x^2\\] and $\\alpha$"), "{screen}");
    assert!(screen.contains("\\] then $\\beta$"), "{screen}");
    assert!(screen.contains("so γ"), "{screen}");
}
