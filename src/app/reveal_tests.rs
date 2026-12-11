//! Normal mode draws the cursor's line rendered (`layout.reveal = "insert"`,
//! #217): which lines show their source in each mode, the cursor moving
//! over the text as it is drawn, and where its caret is.

use super::*;
use crate::test_support::app_with;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{backend::TestBackend, Terminal};

/// The default config, as the event loop leaves it after the first input.
fn app_rendered(text: &str) -> App {
    let mut app = crate::test_support::app_rendered(text);
    app.sync_after_input();
    app
}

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

/// The cursor's column on line 0 after `keys`, from the start of the line.
fn col_after(app: &mut App, keys: &str) -> usize {
    feed(app, keys);
    app.buffer.cursor.col
}

#[test]
fn h_and_l_step_over_the_characters_drawn() {
    // A=0 ' '=1 **=2,3 bold=4..7 **=8,9 ' '=10 word=11..14
    let mut app = app_rendered("A **bold** word\n");
    assert_eq!(col_after(&mut app, "l"), 1);
    assert_eq!(col_after(&mut app, "l"), 4, "over the hidden `**`");
    assert_eq!(col_after(&mut app, "3l"), 7);
    assert_eq!(col_after(&mut app, "l"), 10, "over the closing `**`");
    assert_eq!(col_after(&mut app, "h"), 7);
    assert_eq!(col_after(&mut app, "3h"), 4);
    assert_eq!(col_after(&mut app, "h"), 1);
    assert_eq!(col_after(&mut app, "9h"), 0, "a count past the start stops at it");
    assert_eq!(col_after(&mut app, "h"), 0);
    assert_eq!(col_after(&mut app, "99l"), 14, "and past the end at the last character");
}

#[test]
fn word_motions_skip_hidden_markers_and_link_addresses() {
    let line = "A **bold** word and a [link](https://example.com/u) here.";
    let at = |needle: &str| line.rfind(needle).unwrap();
    let mut app = app_rendered(&format!("{line}\nnext\n"));
    for want in ["bold", "word", "and", "a [", "link", "here", "."] {
        let want = at(want);
        assert_eq!(col_after(&mut app, "w"), want, "w to {want}");
    }
    feed(&mut app, "w");
    assert_eq!((app.buffer.cursor.line, app.buffer.cursor.col), (1, 0));
    feed(&mut app, "b");
    assert_eq!((app.buffer.cursor.line, app.buffer.cursor.col), (0, at(".")));
    for want in ["here", "link", "a [", "and", "word", "bold", "A"] {
        assert_eq!(col_after(&mut app, "b"), at(want), "b to {want}");
    }
    // `e` ends on a word's last character, past the `**` before it.
    assert_eq!(col_after(&mut app, "e"), at("bold") + 3);
    assert_eq!(col_after(&mut app, "e"), at("word") + 3);
    feed(&mut app, "0");
    assert_eq!(col_after(&mut app, "2w"), at("word"), "a count counts the words drawn");
}

#[test]
fn zero_caret_and_dollar_land_on_drawn_text() {
    let mut app = app_rendered("## **Title** here\n- item **x**\n> quoted\n");
    assert_eq!(app.buffer.cursor.col, 5, "the start of the file rests on the first drawn character");
    assert_eq!(col_after(&mut app, "$"), "## **Title** here".len() - 1);
    assert_eq!(col_after(&mut app, "0"), 5);
    assert_eq!(col_after(&mut app, "$^"), 5);
    feed(&mut app, "j");
    assert_eq!(col_after(&mut app, "0"), 2, "past the bullet");
    assert_eq!(col_after(&mut app, "$"), "- item **x".len() - 1);
    feed(&mut app, "j0");
    assert_eq!(app.buffer.cursor.col, 2, "past the quote bar");
}

#[test]
fn the_first_motion_from_a_hidden_character_moves_from_where_the_caret_is() {
    let mut app = crate::test_support::app_rendered("# Title here\n");
    assert_eq!(app.buffer.cursor.col, 0, "opened on the hidden `#`, drawn on T");
    assert_eq!(col_after(&mut app, "l"), 3, "one past T");
    let mut app = crate::test_support::app_rendered("# Title here\n");
    assert_eq!(col_after(&mut app, "w"), 8);
}

#[test]
fn a_line_motion_onto_a_hidden_character_moves_off_it_and_keeps_its_goal() {
    let mut app = app_rendered("abcdef\nab**cd**\nabcdef\n");
    feed(&mut app, "3l");
    feed(&mut app, "j");
    assert_eq!((app.buffer.cursor.line, app.buffer.cursor.col), (1, 4), "off the `**`, onto c");
    feed(&mut app, "j");
    assert_eq!((app.buffer.cursor.line, app.buffer.cursor.col), (2, 3), "the goal is kept");
}

#[test]
fn a_line_motion_into_drawn_math_lands_on_it() {
    let mut app = app_rendered("Math inline: $\\alpha + \\beta$ and\nThe line above it is long\n");
    feed(&mut app, "j020lk");
    assert_eq!(app.buffer.cursor.col, "Math inline: $".len(), "on the α + β, not past it");
}

#[test]
fn reveal_cursor_moves_over_the_source() {
    let mut app = app_with("A **bold** word\n");
    assert_eq!(col_after(&mut app, "ll"), 2);
    assert_eq!(col_after(&mut app, "0w"), 2);
}

#[test]
fn insert_and_visual_move_over_the_source() {
    let mut app = app_rendered("A **bold** word\n");
    feed(&mut app, "lv");
    assert_eq!(col_after(&mut app, "l"), 2, "Visual shows the `**` and moves onto it");
    esc(&mut app);
    assert_eq!(app.buffer.cursor.col, 4, "back in Normal, off the hidden marker");
}

/// The caret's cell after `keys`, from where it was before them.
fn caret_moves(app: &mut App, keys: &str) -> (i32, i32) {
    let (_, before) = draw(app, 60, 10);
    feed(app, keys);
    let (_, after) = draw(app, 60, 10);
    let (b, a) = (before.unwrap(), after.unwrap());
    (i32::from(a.0) - i32::from(b.0), i32::from(a.1) - i32::from(b.1))
}

#[test]
fn the_caret_is_drawn_on_the_character_as_it_is_drawn() {
    let mut app = app_rendered("A **bold** word\n");
    assert_eq!(caret_moves(&mut app, "ll"), (2, 0), "b is the third cell drawn");
    assert_eq!(caret_moves(&mut app, "w"), (5, 0));

    // Wide characters take two cells.
    let mut app = app_rendered("漢**字** x\n");
    assert_eq!(caret_moves(&mut app, "l"), (2, 0));
    assert_eq!(caret_moves(&mut app, "l"), (2, 0), "past the hidden `**`, the space after 字");

    // A tab is drawn to its stop, the caret on its last cell in Normal mode.
    let mut app = app_rendered("a\t**b**\n");
    assert_eq!(caret_moves(&mut app, "l"), (3, 0));
    assert_eq!(caret_moves(&mut app, "l"), (1, 0), "b at the stop");

    // Inline math: its symbols stand for its source, the cursor on them.
    let mut app = app_rendered("$\\alpha$ x\n");
    assert_eq!(app.buffer.cursor.col, 1, "on the math, not its hidden `$`");
    assert_eq!(caret_moves(&mut app, "l"), (1, 0), "α is one cell");
    assert_eq!(app.buffer.cursor.col, 8);
    assert_eq!(caret_moves(&mut app, "h"), (-1, 0));
    assert_eq!(app.buffer.cursor.col, 1);
}

#[test]
fn the_caret_is_on_the_row_the_drawn_text_wraps_to() {
    // Raw, the addresses wrap the line over several rows; drawn, it is one.
    let link = "[a](https://example.com/a/very/long/address/indeed) ";
    let mut app = app_rendered(&format!("{}end\n", link.repeat(3)));
    feed(&mut app, "$");
    let (rows, caret) = draw(&mut app, 60, 10);
    let (row, text) = row_with(&rows, "a a a end").unwrap_or_else(|| panic!("{rows:#?}"));
    assert_eq!(text, "a a a end");
    let caret = caret.unwrap();
    assert_eq!(usize::from(caret.1), row);
    let x = rows[row].find("end").unwrap() + 2;
    assert_eq!(usize::from(caret.0), x, "on the d of end: {rows:#?}");
}

#[test]
fn a_search_hit_in_hidden_text_reveals_its_line_until_the_cursor_leaves() {
    let mut app = app_rendered("see [site](https://example.com/u) now\nplain word\n");
    feed(&mut app, "/example");
    key(&mut app, KeyCode::Enter);
    assert_eq!(app.buffer.cursor.col, "see [site](https://".len());
    assert!(!app.cursor_line_rendered() && !app.line_rendered(0));
    let (rows, _) = draw(&mut app, 60, 10);
    assert!(row_with(&rows, "see [site](https://example.com/u) now").is_some(), "{rows:#?}");
    // On the revealed line the cursor moves over the source.
    assert_eq!(col_after(&mut app, "l"), "see [site](https://e".len());

    feed(&mut app, "j");
    assert!(app.cursor_line_rendered() && app.line_rendered(0));
    feed(&mut app, "k");
    assert!(app.cursor_line_rendered(), "coming back does not reveal it again");
    assert!(app.rests_at(app.buffer.cursor), "and the cursor is on drawn text");

    // A hit on drawn text reveals nothing.
    feed(&mut app, "/now");
    key(&mut app, KeyCode::Enter);
    assert!(app.cursor_line_rendered());
    // `n` onto a hidden hit reveals, `n` off it ends that.
    feed(&mut app, "/https");
    key(&mut app, KeyCode::Enter);
    assert!(!app.line_rendered(0));
    feed(&mut app, "/plain");
    key(&mut app, KeyCode::Enter);
    assert!(app.line_rendered(0) && app.cursor_line_rendered());
}

#[test]
fn a_search_hit_on_a_marker_reveals_it() {
    let mut app = app_rendered("x\nsome **bold** text\n");
    feed(&mut app, "/\\*\\*");
    key(&mut app, KeyCode::Enter);
    assert_eq!((app.buffer.cursor.line, app.buffer.cursor.col), (1, 5));
    assert!(!app.line_rendered(1));
}

/// A scratch directory with `note.md` holding `body` and `files`, opened.
fn vault(body: &str, files: &[(&str, &str)]) -> (std::path::PathBuf, App) {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let d = std::env::temp_dir().join(format!("shoin-reveal-{t}-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    for (name, text) in files {
        std::fs::write(d.join(name), text).unwrap();
    }
    std::fs::write(d.join("note.md"), body).unwrap();
    let mut app = App::new(Config::default(), Some(d.join("note.md")), None).unwrap();
    app.sync_after_input();
    (d, app)
}

#[test]
fn gf_and_gx_follow_a_rendered_link_from_its_text() {
    let (d, mut app) = vault("see [the other](other.md) now\n", &[("other.md", "other\n")]);
    assert!(app.cursor_line_rendered());
    feed(&mut app, "w");
    assert_eq!(app.buffer.cursor.col, "see [".len(), "onto the link text, past its `[`");
    feed(&mut app, "gf");
    assert_eq!(app.buffer.path.as_deref(), Some(d.join("other.md").as_path()));

    let (_d, mut app) = vault("see [[shot.webp]]\n", &[]);
    feed(&mut app, "w");
    assert_eq!(app.buffer.cursor.col, "see [[".len());
    feed(&mut app, "gx");
    let flash = app.flash.as_ref().and_then(|f| f.text.clone()).unwrap_or_default();
    assert_eq!(flash, "no picture called \"shot.webp\"");
}

#[test]
fn tex_math_follows_the_setting() {
    use crate::render::markdown::block::BlockCache;
    use crate::text::buffer::Syntax;
    let tex = |reveal: &str| {
        let mut config = Config::default();
        config.layout.reveal = reveal.into();
        let mut app = crate::test_support::app_with_config("so $\\alpha^2$ and \\(\\beta\\) end\n", config);
        app.buffer.syntax = Syntax::Tex;
        app.blocks = BlockCache::build(&app.buffer, app.config.markdown.math, app.config.editor.tab_width);
        app.sync_after_input();
        app
    };
    let mut app = tex("insert");
    let (rows, _) = draw(&mut app, 60, 10);
    assert!(row_with(&rows, "so α² and β end").is_some(), "{rows:#?}");
    assert_eq!(col_after(&mut app, "w"), 4, "onto the math");
    assert_eq!(col_after(&mut app, "w"), "so $\\alpha^2$ ".len(), "past it, onto `and`");
    feed(&mut app, "i");
    let (rows, _) = draw(&mut app, 60, 10);
    assert!(row_with(&rows, "so $\\alpha^2$ and \\(\\beta\\) end").is_some(), "{rows:#?}");

    let mut app = tex("cursor");
    let (rows, _) = draw(&mut app, 60, 10);
    assert!(row_with(&rows, "so $\\alpha^2$").is_some(), "{rows:#?}");
}

#[test]
fn read_only_is_unchanged() {
    for reveal in ["insert", "cursor"] {
        let mut config = Config::default();
        config.layout.reveal = reveal.into();
        let mut app = crate::test_support::app_with_config(NOTE, config);
        app.set_view(true);
        app.sync_after_input();
        assert_eq!(app.active, ActiveSet::none(), "{reveal}");
        assert!(app.cursor_line_rendered() && app.line_rendered(0));
        let (rows, _) = draw(&mut app, 80, 12);
        assert!(row_with(&rows, "A bold word and a link here.").is_some(), "{rows:#?}");
    }
}

#[test]
fn a_click_on_a_rendered_line_lands_on_drawn_text() {
    use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
    let mut app = app_rendered("A **bold** word\nnext\n");
    feed(&mut app, "j");
    let (rows, _) = draw(&mut app, 60, 10);
    let (row, _) = row_with(&rows, "A bold word").unwrap();
    let x = rows[row].find("bold").unwrap() as u16;
    for kind in [MouseEventKind::Down(MouseButton::Left), MouseEventKind::Up(MouseButton::Left)] {
        app.on_mouse(MouseEvent { kind, column: x, row: row as u16, modifiers: KeyModifiers::NONE });
        app.sync_after_input();
    }
    assert_eq!((app.buffer.cursor.line, app.buffer.cursor.col), (0, 4));
    assert!(app.cursor_line_rendered());
}

#[test]
fn esc_after_typing_bold_ends_on_its_last_letter() {
    let mut app = app_rendered("x\n");
    feed(&mut app, "A **bold** y");
    for _ in 0..2 {
        key(&mut app, KeyCode::Left);
    }
    esc(&mut app);
    assert_eq!(app.buffer.line_text(0), "x **bold** y");
    assert_eq!(app.buffer.cursor.col, "x **bol".len(), "on the d, not past the hidden `**`");
}

/// The cursor on a line drawn as something else (a laid-out display block,
/// an embed, a table, a rule, an empty list item) in Normal mode: drawn
/// somewhere on screen, and the motions still move. Where exactly is the
/// blocks' track's (#217).
#[test]
fn the_cursor_on_a_drawn_block_line_draws_and_moves() {
    let doc = "top\n![[nothere]]\n$$\nx^2\n$$\n| a | b |\n|---|---|\n| 1 | 2 |\n---\n- \n```\ncode\n```\nend\n";
    let mut app = app_rendered(doc);
    for line in 0..doc.lines().count() {
        app.buffer.cursor = Cursor::new(line, 0);
        app.sync_after_input();
        let (_, caret) = draw(&mut app, 60, 20);
        assert!(caret.is_some(), "line {line}");
        feed(&mut app, "lhwb0$e");
        let (_, caret) = draw(&mut app, 60, 20);
        assert!(caret.is_some(), "line {line}");
    }
}

/// A key and a frame on a 200 KB line drawn rendered under the cursor: the
/// motions read the line's conceal map, not the whole document's.
///
/// ```sh
/// cargo test --release -- --ignored perf_rendered_long_line --nocapture
/// ```
#[test]
#[ignore]
fn perf_rendered_long_line() {
    use std::time::{Duration, Instant};
    let unit = "word and **bold** [l](u) ";
    let mut app = app_rendered(&format!("first\n{}\nlast\n", unit.repeat(200_000 / unit.len())));
    feed(&mut app, "j");
    let mut term = Terminal::new(TestBackend::new(100, 40)).unwrap();
    term.draw(|f| crate::render::frame::render(f, &app)).unwrap();
    let mut worst = Duration::ZERO;
    for keys in ["l", "w", "e", "b", "h", "5l", "$", "0", "x", "u"] {
        let t = Instant::now();
        feed(&mut app, keys);
        term.draw(|f| crate::render::frame::render(f, &app)).unwrap();
        let took = t.elapsed();
        eprintln!("perf_rendered_long_line: {keys:>3} {took:?}");
        worst = worst.max(took);
    }
    if !cfg!(debug_assertions) {
        assert!(worst < Duration::from_millis(50), "worst {worst:?}");
    }
}
