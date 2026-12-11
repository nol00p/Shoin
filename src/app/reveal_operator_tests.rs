//! Operators on a line drawn rendered (#217): they act on what is seen,
//! and the hidden markers follow the text. The logic is
//! `text::markers`; these drive it through the keys.

use super::*;
use crate::test_support::app_with_config;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// Type `keys`, `\u{1b}` standing for Esc.
fn feed(app: &mut App, keys: &str) {
    for c in keys.chars() {
        let code = match c {
            '\u{1b}' => KeyCode::Esc,
            c => KeyCode::Char(c),
        };
        app.on_key(KeyEvent::new(code, KeyModifiers::NONE));
        app.sync_after_input();
    }
}

/// An app on `text` with the cursor at `(line, col)`, lines rendered in
/// Normal mode.
fn rendered(text: &str, line: usize, col: usize) -> App {
    let mut config = crate::config::Config::default();
    config.layout.conceal = true;
    let mut app = app_with_config(text, config);
    app.term_size = (80, 30);
    app.refresh_blocks();
    app.buffer.cursor = Cursor::new(line, col);
    app
}

fn text(app: &App) -> String {
    app.buffer.rope.to_string()
}

fn unnamed(app: &App) -> String {
    app.registers.get(&'"').map(|r| r.text.clone()).unwrap_or_default()
}

/// Each `(text, cursor col, keys)` on line 0, and what the line becomes.
fn check(cases: &[(&str, usize, &str, &str)]) {
    let mut misses = Vec::new();
    for &(before, col, keys, after) in cases {
        let mut app = rendered(before, 0, col);
        feed(&mut app, keys);
        if text(&app) != after {
            misses.push(format!("{before:?} col {col} {keys:?}: {:?}, want {after:?}", text(&app)));
        }
    }
    assert!(misses.is_empty(), "{}", misses.join("\n"));
}

#[test]
fn x_inside_a_span_keeps_it_and_on_its_only_letter_removes_it() {
    check(&[
        ("a **bold** c", 5, "x", "a **bld** c"),
        ("a _it_ c", 3, "x", "a _t_ c"),
        ("a ==hi== c", 4, "x", "a ==i== c"),
        ("a ~~no~~ c", 5, "x", "a ~~n~~ c"),
        ("a `code` c", 3, "x", "a `ode` c"),
        ("a [link](http://u) c", 3, "x", "a [ink](http://u) c"),
        ("a **b** c", 4, "x", "a  c"),
        ("a `b` c", 3, "x", "a  c"),
        ("a [b](http://u) c", 3, "x", "a  c"),
        // `3x` counts what is seen: over the closing `**`.
        ("**ab** cd", 3, "3x", "**a**d"),
        // `X` before the cursor, over the hidden `**`.
        ("**ab** cd", 7, "2X", "**a**cd"),
    ]);
}

#[test]
fn x_lands_on_a_seen_character() {
    let mut app = rendered("a **b**", 0, 4);
    feed(&mut app, "x");
    assert_eq!(text(&app), "a ");
    assert_eq!(app.buffer.cursor.col, 1);
    let mut app = rendered("**b** c", 0, 2);
    feed(&mut app, "x");
    assert_eq!(text(&app), " c");
    assert_eq!(app.buffer.cursor.col, 0);
}

#[test]
fn dw_and_yw_on_a_bold_word_take_its_markers_so_p_puts_it_bold() {
    let mut app = rendered("**bold** next", 0, 2);
    feed(&mut app, "yw");
    assert_eq!(text(&app), "**bold** next");
    assert!(unnamed(&app).starts_with("**bold**"), "{:?}", unnamed(&app));
    let mut app = rendered("**bold** next", 0, 2);
    feed(&mut app, "dw");
    assert!(!text(&app).contains('*'), "{:?}", text(&app));
    assert!(unnamed(&app).starts_with("**bold**"), "{:?}", unnamed(&app));
    // Put after the last letter of `next`: bold.
    feed(&mut app, "$p");
    assert!(text(&app).contains("**bold**"), "{:?}", text(&app));
}

#[test]
fn a_put_into_the_same_style_adds_no_markers() {
    // `yl` on the `x` of `**x**` yanks it bold; put into another bold word,
    // it joins that word.
    let mut app = rendered("**x** **bold**", 0, 2);
    feed(&mut app, "yl");
    assert_eq!(unnamed(&app), "**x**");
    app.buffer.cursor = Cursor::new(0, 9);
    feed(&mut app, "p");
    assert_eq!(text(&app), "**x** **boxld**");
}

#[test]
fn deleting_all_of_a_links_text_removes_the_link() {
    check(&[
        ("see [docs](http://x.y) now", 5, "diw", "see  now"),
        ("see [docs](http://x.y) now", 5, "x", "see [ocs](http://x.y) now"),
        ("see [the docs](http://x.y) now", 9, "D", "see [the ](http://x.y)"),
    ]);
}

#[test]
fn drawn_math_goes_whole() {
    // `$\alpha$` is drawn `α`: `x` on it takes it all, `$`s and all, and
    // `dw` from before it leaves it.
    check(&[
        (r"a $\alpha$ b", 3, "x", "a  b"),
        (r"a $\alpha$ b", 0, "dw", r"$\alpha$ b"),
        (r"a $\alpha$ b", 10, "X", "a  b"),
    ]);
}

#[test]
fn d0_keeps_the_line_structure() {
    check(&[
        ("## Heading", 7, "d0", "## ing"),
        ("- **ab** c", 5, "d0", "- **b** c"),
    ]);
}

#[test]
fn cw_on_a_bold_word_types_bold() {
    let mut app = rendered("a **bold** c", 0, 4);
    feed(&mut app, "cwnew\u{1b}");
    assert_eq!(text(&app), "a **new** c");
    // Nothing typed: no empty pair is left.
    let mut app = rendered("a **bold** c", 0, 4);
    feed(&mut app, "cw\u{1b}");
    assert_eq!(text(&app), "a  c");
    // `ciw` the same.
    let mut app = rendered("a **bold** c", 0, 5);
    feed(&mut app, "ciwnew\u{1b}");
    assert_eq!(text(&app), "a **new** c");
}

#[test]
fn undo_takes_back_the_whole_edit_in_one_step() {
    let mut app = rendered("a **b** c", 0, 4);
    feed(&mut app, "x");
    assert_eq!(text(&app), "a  c");
    feed(&mut app, "u");
    assert_eq!(text(&app), "a **b** c");
    let mut app = rendered("a **bold** c", 0, 4);
    feed(&mut app, "cw\u{1b}");
    feed(&mut app, "u");
    assert_eq!(text(&app), "a **bold** c");
}

#[test]
fn dot_repeats_the_rendered_edit() {
    let mut app = rendered("a **bc** d", 0, 4);
    feed(&mut app, "x");
    assert_eq!(text(&app), "a **c** d");
    feed(&mut app, ".");
    assert_eq!(text(&app), "a  d");
}

#[test]
fn case_operators_leave_markers_and_addresses_alone() {
    check(&[("[docs](http://x.y) now", 1, "gU$", "[DOCS](http://x.y) NOW")]);
}

#[test]
fn linewise_operators_are_unchanged() {
    let mut app = rendered("**a**\nb", 0, 2);
    feed(&mut app, "yy");
    assert_eq!(unnamed(&app), "**a**\n");
    feed(&mut app, "dd");
    assert_eq!(text(&app), "b");
}

#[test]
fn source_lines_take_the_source() {
    // Conceal off, or `reveal = "cursor"`: the line shows its source, and
    // `x` takes what it is on, as before.
    let mut app = rendered("a **b** c", 0, 4);
    app.config.layout.conceal = false;
    feed(&mut app, "x");
    assert_eq!(text(&app), "a **** c");
    let mut app = rendered("a **b** c", 0, 4);
    app.config.layout.reveal = "cursor".into();
    feed(&mut app, "x");
    assert_eq!(text(&app), "a **** c");
    let mut app = rendered("**bold** next", 0, 2);
    app.config.layout.reveal = "cursor".into();
    feed(&mut app, "dw");
    assert_eq!(text(&app), "**** next");
    assert_eq!(unnamed(&app), "bold");
}

#[test]
fn motions_go_over_the_text_as_seen() {
    check(&[
        // `dw` on a bold word goes on past its hidden `**` to the next word.
        ("**bold** next", 2, "dw", "next"),
        ("a **bold** next", 0, "2dw", "next"),
        // `db` from `next` back over the hidden `**` to `bold`.
        ("**bold** next", 9, "db", "next"),
        // `de` from inside the bold word: its end, the `**` follow.
        ("**bold** next", 3, "de", "**b** next"),
        // `dl` on the last letter seen, `3dl` over the `**`.
        ("**ab**", 3, "dl", "**a**"),
        ("**ab** cd", 3, "3dl", "**a**d"),
        // `dh` at the first letter seen does nothing to the hidden `**`.
        ("**ab**", 2, "dh", "**ab**"),
        ("**ab**", 3, "dh", "**b**"),
        // A link: `dw` from before it, then the whole link with `d2w`.
        ("see [the docs](http://x.y) now", 0, "dw", "[the docs](http://x.y) now"),
        ("see [the docs](http://x.y) now", 5, "d2w", "see now"),
    ]);
    let mut app = rendered("**bold** next", 0, 2);
    feed(&mut app, "dw");
    assert_eq!(unnamed(&app), "**bold** ");
}
