//! Normal mode draws the cursor's line rendered (`layout.reveal = "insert"`,
//! #217): which lines show their source in each mode, the cursor moving
//! over the text as it is drawn, and where its caret is.

use super::*;
use crate::test_support::{app_rendered, app_with};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{backend::TestBackend, Terminal};

fn feed(app: &mut App, keys: &str) {
    for c in keys.chars() {
        key(app, KeyCode::Char(c));
    }
}

fn key(app: &mut App, code: KeyCode) {
    app.on_key(KeyEvent::new(code, KeyModifiers::NONE));
    app.sync_after_input();
}

fn esc(app: &mut App) {
    key(app, KeyCode::Esc);
}

/// `app` drawn at `w`×`h`: its rows, and the caret.
fn draw(app: &mut App, w: u16, h: u16) -> (Vec<String>, Option<(u16, u16)>) {
    app.refresh_blocks();
    app.term_size = (w, h);
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    t.draw(|f| crate::render::frame::render(f, app)).unwrap();
    let caret = t.get_cursor_position().ok().map(|p| (p.x, p.y));
    let buf = t.backend().buffer().clone();
    let rows = (0..h).map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>()).collect();
    (rows, caret)
}

/// The row holding `needle`, trimmed, and where it is.
fn row_with(rows: &[String], needle: &str) -> Option<(usize, String)> {
    rows.iter().enumerate().find(|(_, r)| r.contains(needle)).map(|(i, r)| (i, r.trim().to_string()))
}

const NOTE: &str = "A **bold** word and a [link](https://example.com/u) here.\nplain line\n";

#[test]
fn normal_mode_draws_the_cursor_line_rendered_and_insert_shows_its_source() {
    let mut app = app_rendered(NOTE);
    assert!(app.cursor_line_rendered());
    assert!(app.line_rendered(0) && app.line_rendered(1));
    assert_eq!(app.active, ActiveSet::none());
    let (rows, _) = draw(&mut app, 80, 12);
    assert!(row_with(&rows, "A bold word and a link here.").is_some(), "{rows:#?}");

    feed(&mut app, "i");
    assert!(!app.cursor_line_rendered());
    assert!(!app.line_rendered(0) && app.line_rendered(1));
    let (rows, _) = draw(&mut app, 80, 12);
    assert!(row_with(&rows, "A **bold** word and a [link](https://example.com/u) here.").is_some(), "{rows:#?}");

    esc(&mut app);
    assert!(app.cursor_line_rendered());
    let (rows, _) = draw(&mut app, 80, 12);
    assert!(row_with(&rows, "A bold word and a link here.").is_some(), "{rows:#?}");
}

#[test]
fn reveal_cursor_keeps_the_cursor_line_raw_in_every_mode() {
    let mut app = app_with(NOTE);
    assert_eq!(app.reveal(), Reveal::Cursor);
    assert!(!app.cursor_line_rendered());
    assert!(!app.line_rendered(0) && app.line_rendered(1));
    let (rows, _) = draw(&mut app, 80, 12);
    assert!(row_with(&rows, "A **bold** word").is_some(), "{rows:#?}");
}

#[test]
fn set_reveal_changes_it_live_and_toggles_bare() {
    let mut app = app_rendered(NOTE);
    app.run_command("set reveal cursor");
    app.sync_after_input();
    assert_eq!(app.config.layout.reveal, "cursor");
    assert!(!app.cursor_line_rendered());
    assert_eq!((app.active.start, app.active.end), (0, 0));
    app.run_command("set reveal");
    app.sync_after_input();
    assert_eq!(app.config.layout.reveal, "insert");
    assert!(app.cursor_line_rendered());
    app.run_command("set reveal sometimes");
    assert_eq!(app.config.layout.reveal, "insert", "a word it does not take changes nothing");
}

#[test]
fn the_config_takes_reveal_both_ways_and_names_a_bad_value() {
    let cfg = crate::config::parse("[layout]\nreveal = \"cursor\"\n").unwrap();
    let mut app = crate::test_support::app_with_config(NOTE, cfg);
    app.sync_after_input();
    assert!(!app.cursor_line_rendered());
    assert_eq!(crate::config::Config::default().layout.reveal, "insert");
    let cfg = crate::config::parse("[layout]\nreveal = \"never\"\n").unwrap();
    let w = crate::config::validate(&cfg);
    assert!(w.iter().any(|m| m.contains("layout.reveal: insert · cursor")), "{w:?}");
}

#[test]
fn concealment_off_renders_nothing() {
    let mut app = app_rendered(NOTE);
    app.config.layout.conceal = false;
    app.sync_after_input();
    assert!(!app.cursor_line_rendered());
    assert!(!app.line_rendered(1));
}

#[test]
fn visual_shows_the_source_of_the_selection_and_esc_renders_it_again() {
    let mut app = app_rendered("**one** a\n**two** b\n**three** c\n");
    feed(&mut app, "vj");
    assert!(!app.line_rendered(0) && !app.line_rendered(1) && app.line_rendered(2));
    let (rows, _) = draw(&mut app, 60, 10);
    assert!(row_with(&rows, "**one** a").is_some() && row_with(&rows, "**two** b").is_some(), "{rows:#?}");
    assert!(row_with(&rows, "three c").is_some(), "{rows:#?}");
    esc(&mut app);
    assert!(app.cursor_line_rendered());
    let (rows, _) = draw(&mut app, 60, 10);
    assert!(row_with(&rows, "two b").is_some() && row_with(&rows, "**").is_none(), "{rows:#?}");

    feed(&mut app, "V");
    assert!(!app.line_rendered(1) && app.line_rendered(0));
}

#[test]
fn substitute_confirm_shows_the_source_of_its_match() {
    let mut app = app_rendered("**one** a\n**two** b\n");
    app.run_command("%s/two/2/c");
    app.sync_after_input();
    assert!(app.substitute_prompt().is_some());
    assert!(!app.cursor_line_rendered());
    assert!(!app.line_rendered(1) && app.line_rendered(0));
}
