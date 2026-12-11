//! Normal mode draws the cursor's line rendered (`layout.reveal = "insert"`,
//! #217): which lines show their source in each mode, the cursor moving
//! over the text as it is drawn, and where its caret is.

use super::*;
use crate::test_support::app_with;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{backend::TestBackend, Terminal};

/// The default config, the cursor at 1:1 as a file opens, before any input:
/// not settled here, so a test sees what the first key does from there.
fn app_rendered(text: &str) -> App {
    crate::test_support::app_rendered(text)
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
    app.before_frame();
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
    app.before_frame();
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

/// The first key of a session, the cursor never having been settled: it
/// acts on the text drawn, never on the hidden `# ` the file opened on.
#[test]
fn the_first_key_on_a_heading_acts_on_its_text() {
    let cases: [(&str, &str); 6] = [
        ("x", "# itle\nbody\n"),
        ("iZ\x1b", "# ZTitle\nbody\n"),
        ("aZ\x1b", "# TZitle\nbody\n"),
        ("rZ", "# Zitle\nbody\n"),
        ("~", "# title\nbody\n"),
        // Normal mode binds no `s`: nothing changes, `Z` is unbound too.
        ("sZ", "# Title\nbody\n"),
    ];
    for (keys, want) in cases {
        let mut app = app_rendered("# Title\nbody\n");
        assert_eq!(app.buffer.cursor.col, 0, "opens at 1:1");
        for c in keys.chars() {
            key(&mut app, if c == '\x1b' { KeyCode::Esc } else { KeyCode::Char(c) });
        }
        assert_eq!(app.buffer.rope.to_string(), want, "{keys:?}");
        assert!(app.rests_at(app.buffer.cursor), "{keys:?}");
    }
}

/// A file opened on a heading: the cursor is on its text from the start,
/// before any key, so the first frame and the first key agree.
#[test]
fn a_file_opens_with_the_cursor_on_drawn_text() {
    let (d, app) = vault_unsettled("# Title\nbody\n");
    assert_eq!((app.buffer.cursor.line, app.buffer.cursor.col), (0, 2));
    assert!(app.rests_at(app.buffer.cursor));
    std::fs::remove_dir_all(d).ok();
}

/// `vault` without the first input's settle: as `App::new` leaves it.
fn vault_unsettled(body: &str) -> (std::path::PathBuf, App) {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let d = std::env::temp_dir().join(format!("shoin-reveal-new-{t}-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("note.md"), body).unwrap();
    let app = App::new(Config::default(), Some(d.join("note.md")), None).unwrap();
    (d, app)
}

/// A config reload that turns `reveal` from `cursor` to `insert` with the
/// cursor on a marker moves it off, with no key pressed.
#[test]
fn a_config_reload_to_reveal_insert_moves_the_cursor_off_a_marker() {
    let mut app = crate::test_support::app_with("x\n- item\n");
    feed(&mut app, "j0");
    assert_eq!(app.buffer.cursor.col, 0, "raw: on the bullet");
    app.adopt_config(Config::default());
    assert_eq!(app.buffer.cursor.col, 2, "on the item's text");
    assert!(app.rests_at(app.buffer.cursor));
    let pane = app.layout.pane(app.focus_pane).unwrap().cursor;
    assert_eq!(pane.col, 2, "and the pane remembers it there");
}

/// A file that changed on disk under a clean buffer is reloaded between
/// inputs; the frame after it has the cursor on drawn text.
#[test]
fn a_reload_from_disk_leaves_the_cursor_on_drawn_text() {
    let (d, mut app) = vault_unsettled("# Title\nbody text\n");
    feed(&mut app, "j0");
    assert_eq!((app.buffer.cursor.line, app.buffer.cursor.col), (1, 0));
    std::fs::write(d.join("note.md"), "# Title\n## Other heading\n").unwrap();
    // Older than the settle time a half-written file is given.
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(10);
    std::fs::File::options().write(true).open(d.join("note.md")).unwrap().set_modified(old).unwrap();
    assert!(app.check_disk(), "reloaded");
    app.before_frame();
    assert_eq!((app.buffer.cursor.line, app.buffer.cursor.col), (1, 3));
    std::fs::remove_dir_all(d).ok();
}

/// `500w` over a 200 KB paragraph reads the line once, not once a word.
///
/// ```sh
/// cargo test --release -- --ignored perf_counted_word_motions --nocapture
/// ```
#[test]
#[ignore]
fn perf_counted_word_motions() {
    use std::time::{Duration, Instant};
    let unit = "word and **bold** [l](u) ";
    let mut app = app_rendered(&format!("first\n{}\nlast\n", unit.repeat(200_000 / unit.len())));
    feed(&mut app, "j");
    let mut term = Terminal::new(TestBackend::new(100, 40)).unwrap();
    term.draw(|f| crate::render::frame::render(f, &app)).unwrap();
    let mut worst = Duration::ZERO;
    for keys in ["500w", "500e", "500b", "500l", "500h", "50w"] {
        let t = Instant::now();
        feed(&mut app, keys);
        term.draw(|f| crate::render::frame::render(f, &app)).unwrap();
        let took = t.elapsed();
        eprintln!("perf_counted_word_motions: {keys:>4} {took:?}");
        worst = worst.max(took);
    }
    if !cfg!(debug_assertions) {
        assert!(worst < Duration::from_millis(50), "worst {worst:?}");
    }
}

/// A search's reveal ends when the text changes under it: `dd` of the
/// revealed line leaves the next one rendered.
#[test]
fn a_search_reveal_ends_when_the_buffer_changes() {
    let mut app = app_rendered("see [site](https://example.com/u) now\n- item with `code` end\n");
    feed(&mut app, "/example");
    key(&mut app, KeyCode::Enter);
    assert!(!app.cursor_line_rendered());
    feed(&mut app, "dd");
    assert_eq!(app.buffer.rope.to_string(), "- item with `code` end\n");
    assert!(app.cursor_line_rendered(), "the line that took its place is drawn");
    assert_ne!(app.active_set(None), ActiveSet { start: 0, end: 0 });
    assert!(app.rests_at(app.buffer.cursor));

    // An edit on the revealed line ends it too, an undo as well.
    let mut app = app_rendered("see [site](https://example.com/u) now\n");
    feed(&mut app, "/example");
    key(&mut app, KeyCode::Enter);
    assert!(!app.cursor_line_rendered());
    feed(&mut app, "x");
    assert!(app.cursor_line_rendered());
}

/// `f`, `F`, `t` and `T` find the characters drawn: a hidden `*` is not
/// found, `t` stops on the drawn character before its find (never on it, as
/// `f`), and `;` and `,` go on to the next.
#[test]
fn finds_on_a_rendered_line_go_by_the_characters_drawn() {
    // A=0 ' '=1 **=2,3 bold=4..7 **=8,9 ' '=10 and=11..13 ' '=14
    // **=15,16 big=17..19 **=20,21 ' '=22 end=23..25
    let text = "A **bold** and **big** end\n";
    let mut app = app_rendered(text);
    assert_eq!(col_after(&mut app, "tb"), 1, "before the b, past nothing hidden");
    assert_eq!(col_after(&mut app, ";"), 14, "on to the next b, before its hidden `**`");
    assert_eq!(col_after(&mut app, ","), 5, "back: after the b of bold");
    let mut app = app_rendered(text);
    assert_eq!(col_after(&mut app, "fd"), 7);
    assert_eq!(col_after(&mut app, ";"), 13);
    assert_eq!(col_after(&mut app, ";"), 25, "past the hidden `**`");
    assert_eq!(col_after(&mut app, ","), 13);
    let mut app = app_rendered(text);
    assert_eq!(col_after(&mut app, "$F*"), 25, "a hidden `*` is not there to find");
    assert_eq!(col_after(&mut app, ";"), 25);
    assert_eq!(col_after(&mut app, "0t*"), 0);
    assert_eq!(col_after(&mut app, "$Tb"), 18);
    assert_eq!(col_after(&mut app, ";"), 5);
    assert!(app.rests_at(app.buffer.cursor));
}

/// `/pat/+1` lands on the next line's start, which is not the hit: a
/// heading's hidden `#` there reveals nothing, and the cursor rests on its
/// text.
#[test]
fn a_search_with_a_line_offset_reveals_nothing() {
    let mut app = app_rendered("find me\n# Heading\n");
    feed(&mut app, "/find/+1");
    key(&mut app, KeyCode::Enter);
    assert_eq!(app.buffer.cursor.line, 1);
    assert!(app.cursor_line_rendered(), "not revealed");
    assert_eq!(app.buffer.cursor.col, 2);
}

/// Keys handled in one input (a macro, `.`, a batch): a motion right after
/// an edit reads the line as it now is, as it would key by key.
#[test]
fn a_motion_right_after_an_edit_reads_the_new_line() {
    // `x` makes the line a heading; `0` in the same input lands past its
    // `## `, not on the `#` the stale paragraph kind would leave visible.
    let mut app = app_rendered("x## head\nnext\n");
    app.sync_after_input();
    for c in "x0".chars() {
        app.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    }
    assert_eq!(app.buffer.line_text(0), "## head");
    assert_eq!(app.buffer.cursor.col, 3, "on the h");
}

/// Undo and redo land on drawn text.
#[test]
fn undo_and_redo_land_on_drawn_text() {
    let mut app = app_rendered("plain\n");
    feed(&mut app, "O- **a** b");
    esc(&mut app);
    feed(&mut app, "j0x");
    assert_eq!(app.buffer.rope.to_string(), "- **a** b\nlain\n");
    feed(&mut app, "k0");
    assert_eq!(app.buffer.cursor.col, 4, "on the a");
    feed(&mut app, "u");
    assert_eq!(app.buffer.rope.to_string(), "- **a** b\nplain\n");
    assert!(app.rests_at(app.buffer.cursor), "{:?}", app.buffer.cursor);
    let mut app2 = app_rendered("- **a** b\n");
    feed(&mut app2, "dd");
    feed(&mut app2, "u");
    assert_eq!(app2.buffer.cursor.col, 4, "undo of dd: on the a, past the bullet and the `**`");
    app2.on_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL));
    app2.sync_after_input();
    feed(&mut app2, "u");
    assert!(app2.rests_at(app2.buffer.cursor));
}

/// Two panes on one document: each pane's cursor rests on drawn text when
/// it takes the focus, even when the other pane's edit moved the text.
#[test]
fn split_panes_on_one_document_rest_on_drawn_text() {
    let mut app = app_rendered("# Title\nbody\n");
    feed(&mut app, ":split");
    key(&mut app, KeyCode::Enter);
    assert!(app.rests_at(app.buffer.cursor));
    feed(&mut app, "jI## ");
    esc(&mut app);
    feed(&mut app, "k");
    assert_eq!(app.buffer.cursor.col, 3, "the goal Esc left on the b");
    app.on_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL));
    feed(&mut app, "wj");
    assert_eq!((app.buffer.cursor.line, app.buffer.cursor.col), (1, 3), "on the b of the new heading");
}

/// Folds in the default mode: `zc` on a heading, and `j`/`k` over the fold
/// land on drawn text.
#[test]
fn folds_land_on_drawn_text() {
    let mut app = app_rendered("# One\ntext\n# Two\nmore\n");
    feed(&mut app, "zc");
    assert!(app.rests_at(app.buffer.cursor));
    feed(&mut app, "j");
    assert_eq!((app.buffer.cursor.line, app.buffer.cursor.col), (2, 2));
    feed(&mut app, "k");
    assert_eq!((app.buffer.cursor.line, app.buffer.cursor.col), (0, 2));
}

/// A mouse drag across a rendered line selects in Visual, which shows the
/// source; the release leaves the cursor where the drag ended.
#[test]
fn a_mouse_drag_shows_the_source_of_the_selection() {
    use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
    let mut app = app_rendered("A **bold** word\nnext\n");
    let (rows, _) = draw(&mut app, 60, 10);
    let (row, _) = row_with(&rows, "A bold word").unwrap();
    let from = rows[row].find("bold").unwrap() as u16;
    let to = rows[row].find("word").unwrap() as u16;
    let ev = |kind, column| MouseEvent { kind, column, row: row as u16, modifiers: KeyModifiers::NONE };
    app.on_mouse(ev(MouseEventKind::Down(MouseButton::Left), from));
    app.sync_after_input();
    assert_eq!(app.buffer.cursor.col, 4);
    app.on_mouse(ev(MouseEventKind::Drag(MouseButton::Left), to));
    app.sync_after_input();
    assert!(matches!(app.mode, Mode::Visual));
    assert!(!app.line_rendered(0), "the selection's line shows its source");
    esc(&mut app);
    assert!(app.line_rendered(0) && app.rests_at(app.buffer.cursor));
}
