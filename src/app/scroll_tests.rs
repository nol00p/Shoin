//! The wheel (and `Ctrl-e` / `Ctrl-y`, which share its code): the view
//! moves three rows a notch, and the cursor stays inside it, moving only
//! as far as it must, whatever the rows above or below it are drawn from.

use super::*;
use crate::test_support;
use ratatui::{backend::TestBackend, Terminal};

const W: u16 = 80;
const H: u16 = 20;

fn app_sized(text: &str, w: u16, h: u16) -> App {
    let mut app = test_support::app_with(text);
    app.term_size = (w, h);
    app
}

fn key(app: &mut App, code: KeyCode) {
    app.on_key(KeyEvent::new(code, KeyModifiers::NONE));
    app.sync_after_input();
}

fn feed(app: &mut App, keys: &str) {
    for c in keys.chars() {
        match c {
            '\r' => key(app, KeyCode::Enter),
            '\x1b' => key(app, KeyCode::Esc),
            c => key(app, KeyCode::Char(c)),
        }
    }
}

/// One notch of the wheel, then the frame the event loop draws after it.
fn wheel(app: &mut App, up: bool) -> Vec<String> {
    wheel_set(app, up).1
}

/// One notch of the wheel: the top it sets, and the frame drawn after it.
fn wheel_set(app: &mut App, up: bool) -> (usize, Vec<String>) {
    let kind = if up { MouseEventKind::ScrollUp } else { MouseEventKind::ScrollDown };
    app.on_mouse(MouseEvent { kind, column: 10, row: 5, modifiers: KeyModifiers::NONE });
    app.sync_after_input();
    (app.scroll_hint(), draw(app))
}

/// Draw a frame at the app's size, one string per row, trailing spaces
/// trimmed.
fn draw(app: &mut App) -> Vec<String> {
    app.refresh_blocks();
    app.before_frame();
    let (w, h) = app.term_size;
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    t.draw(|f| crate::render::frame::render(f, app)).unwrap();
    let buf = t.backend().buffer().clone();
    (0..h).map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>().trim_end().to_string()).collect()
}

/// The focused pane's top row and the cursor's row, as the last frame drew
/// them.
fn rows(app: &App) -> (usize, usize) {
    (app.scroll_hint(), frame::shown_row(app))
}

/// The focused pane's text height and `scroll_off` as it applies there.
fn window(app: &App) -> (usize, usize) {
    let area = app.pane_area();
    let rect = app.layout.geometry(area).panes.iter().find(|(id, _)| *id == app.focus_pane).unwrap().1;
    let lay = crate::render::layout::Layout::compute(&app.config.layout, rect.width, rect.height, 0);
    let h = (lay.height as usize).max(1);
    (h, (app.config.editor.scroll_off as usize).min((h - 1) / 2))
}

/// A paragraph wrapped over `n` rows of an 80-column terminal.
fn paragraph(word: &str, n: usize) -> String {
    vec![word; n * 72 / (word.len() + 1)].join(" ")
}

fn tall_math(rows: usize) -> String {
    let rows: Vec<String> = (0..rows).map(|i| format!("a_{{{i}}} & b_{{{i}}}")).collect();
    format!("$$\n\\begin{{pmatrix}}\n{}\n\\end{{pmatrix}}\n$$", rows.join(" \\\\\n"))
}

fn lines(name: &str, n: usize) -> String {
    (0..n).map(|i| format!("{name} {i}\n")).collect()
}

/// Every kind of row the wheel has to pass, mixed.
fn mixed() -> String {
    let mut s = String::from("# Title\n\nshort line\n\n");
    s += &paragraph("word", 6);
    s += "\n\n";
    s += &tall_math(20);
    s += "\n\n| a | b |\n|---|---|\n";
    s += &(0..8).map(|i| format!("| x{i} | y{i} |\n")).collect::<String>();
    s += "\n```mermaid\ngraph TD\n  A-->B\n  B-->C\n```\n\n## Section\n\n";
    s += &paragraph("long", 5);
    s += "\ns\n\n";
    s += &lines("line", 30);
    s
}

/// The document #212 was found in: a Mermaid fence shown as its source,
/// then a paragraph wrapped over five rows with lines after it.
fn reported() -> String {
    let mut s = lines("line", 10);
    s += "\n```mermaid\ngraph TD\n  A-->B\n  B-->C\n  C-->D\n```\n\n## Section\n\n";
    s += &["long"; 60].join(" ");
    s += "\ns\n\n";
    s += &lines("line", 30);
    s
}

/// Lines whose markers are hidden off the cursor: each is shorter, and
/// wraps over fewer rows, than when the cursor is on it.
fn concealed() -> String {
    (0..40)
        .map(|i| format!("a [link number {i}](https://example.com/{i}/a/long/path) and **bold {i}** text that wraps past the measure here\n"))
        .collect()
}

/// The documents and settings the wheel is tried on.
fn cases(reveal: &str) -> Vec<(&'static str, App)> {
    let sized = |text: &str| {
        let mut app = app_sized(text, W, H);
        app.config.layout.reveal = reveal.into();
        app
    };
    let mut out = vec![
        ("mixed", sized(&mixed())),
        ("the report's", sized(&reported())),
        ("concealed", sized(&concealed())),
        ("tall math", sized(&format!("intro\n\n{}\n\nafter\n", tall_math(30)))),
        ("tall math at the ends", sized(&tall_math(30))),
        ("paragraph taller than the pane", sized(&format!("intro\n\n{}\n\nafter\n", paragraph("long", 40)))),
        ("only a tall paragraph", sized(&paragraph("long", 40))),
    ];
    let mut spaced = sized(&format!("{}{}\n{}", lines("line", 20), paragraph("word", 4), lines("more", 20)));
    spaced.config.layout.line_spacing = 1;
    out.push(("line spacing", spaced));
    let mut tight = sized(&mixed());
    tight.config.editor.scroll_off = 0;
    out.push(("scroll_off 0", tight));
    let mut tex = sized(&format!(
        "\\section{{One}}\n\n{}\n\n\\[\n\\begin{{pmatrix}}\n{}\n\\end{{pmatrix}}\n\\]\n\n{}",
        paragraph("text", 4),
        (0..25).map(|i| format!("a_{i} & b_{i}")).collect::<Vec<_>>().join(" \\\\\n"),
        lines("after", 20)
    ));
    tex.buffer.syntax = crate::text::buffer::Syntax::Tex;
    out.push(("tex", tex));
    let mut folded = sized(&format!(
        "# One\n\n{}\n# Two\n\n{}\n# Three\n\n{}",
        lines("one", 30),
        lines("two", 30),
        lines("three", 30)
    ));
    draw(&mut folded);
    feed(&mut folded, "/# Two\rza");
    out.push(("a fold", folded));
    // An embed taller than the pane, between lines and at either end.
    let dir = std::env::temp_dir().join(format!("shoin-wheel-embed-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("frag.md"), lines("frag line", 30)).unwrap();
    for (name, host) in [
        ("a tall embed", format!("{}\n![[frag]]\n\n{}", lines("one", 10), lines("two", 30))),
        ("a tall embed first", format!("![[frag]]\n{}", lines("two", 30))),
        ("a tall embed last", format!("{}\n![[frag]]", lines("one", 20))),
    ] {
        let file = dir.join(format!("{}.md", name.replace(' ', "-")));
        std::fs::write(&file, host).unwrap();
        let mut config = Config::default();
        config.layout.reveal = reveal.into();
        let mut app = App::new(config, Some(file), None).unwrap();
        app.term_size = (W, H);
        app.embed_mode = crate::transclude::Mode::Short;
        out.push((name, app));
    }
    let mut split = sized(&mixed());
    split.term_size = (W, 2 * H);
    feed(&mut split, ":split\r");
    out.push(("a split", split));
    out
}

/// What goes wrong in `app` when it is wheeled up (`up`) or down from
/// `start`, in `mode`, until it reaches that end of the text: a notch that
/// does not move the view while there is more to see, one whose view the
/// frame has to move again to find the cursor, or one that leaves the
/// cursor outside the view.
fn wheel_through(name: &str, mut app: App, mode: &str, start: &str, up: bool) -> Vec<String> {
    draw(&mut app);
    feed(&mut app, start);
    draw(&mut app);
    match mode {
        "insert" => feed(&mut app, "i"),
        "append" => feed(&mut app, "A"),
        "visual" => feed(&mut app, "v"),
        "visual line" => feed(&mut app, "V"),
        "read-only" => app.set_view(true),
        _ => {}
    }
    let mut screen = draw(&mut app);
    let reveal = app.config.layout.reveal.clone();
    let (height, pad) = window(&app);
    let mut wrong = vec![];
    let end = |app: &App| {
        let cache = app.cache.borrow();
        let (first, last) = cache.line_rows(app.buffer.last_line());
        let reachable = if app.mode.allows_past_end() { cache.total_rows() - 1 } else { last };
        if app.view {
            (last + 1).saturating_sub(height)
        } else if reachable < height {
            0
        } else if reachable > last {
            reachable
        } else if last - first >= height || cache.row(last).unwrap().embedded().is_some() {
            last
        } else {
            first
        }
    };
    for notch in 0..400 {
        let (top, _) = rows(&app);
        if (up && top == 0) || (!up && top == end(&app)) {
            return wrong;
        }
        let (set, next) = wheel_set(&mut app, up);
        let (now, cursor) = rows(&app);
        let what = format!(
            "{name}, {mode}, reveal={reveal}, {start}, wheel {} notch {notch}: top {top} -> {now}, cursor {:?} on row {cursor}",
            if up { "up" } else { "down" },
            app.buffer.cursor
        );
        if !app.view {
            // The view the wheel set is the one drawn: the frame did not
            // have to scroll on to find the cursor.
            if set != now {
                wrong.push(format!("the frame moved the view from {set}: {what}"));
            }
            let lo = if now == 0 { 0 } else { (now + pad).min(end(&app)) };
            let hi = now + height - 1 - pad;
            let total = app.cache.borrow().total_rows();
            if cursor < now || cursor < lo || (cursor > hi && now + height < total) {
                wrong.push(format!("cursor outside the view: {what}"));
            }
        }
        if next == screen {
            wrong.push(format!("stuck: {what}\n{}", next.join("\n")));
            return wrong;
        }
        screen = next;
    }
    wrong.push(format!("{name}, {mode}, reveal={reveal}, {start}: never got to the end"));
    wrong
}

/// From the end, the middle or the start, the cursor at the start or the
/// end of its line: wheeling up reaches the top of the file and wheeling
/// down the end, the view moves every notch, and in every editing mode the
/// cursor keeps its margin until the last line reaches it.
#[test]
fn the_wheel_reaches_both_ends_with_the_cursor_in_view() {
    let modes = ["normal", "insert", "append", "visual", "visual line", "read-only"];
    let mut wrong = vec![];
    for mode in modes {
        for (start, up) in [("G", true), ("G$", true), ("50%$", true), ("50%", false), ("gg", false), ("gg$", false)] {
            for reveal in ["cursor", "insert"] {
                for (name, app) in cases(reveal) {
                    wrong.extend(wheel_through(name, app, mode, start, up));
                }
            }
        }
    }
    std::fs::remove_dir_all(std::env::temp_dir().join(format!("shoin-wheel-embed-{}", std::process::id()))).ok();
    assert!(wrong.is_empty(), "{} failures:\n{}", wrong.len(), wrong.join("\n"));
}

/// The bug report (#212): wheeled up from the end, the cursor reached the
/// first row of its own wrapped line with its column still on a later row,
/// so the next frame scrolled back down to it, and the view stuck there.
/// Plain lines draw the same wherever the cursor is, so every notch moves
/// the view exactly three rows, through paragraphs of any height.
#[test]
fn wheel_up_carries_the_cursor_up_its_own_wrapped_line() {
    for n in 2..=9 {
        let mut app = app_sized(&format!("{}\n{}\ns\n\n{}", lines("above", 20), paragraph("long", n), lines("below", 20)), W, H);
        draw(&mut app);
        for start in ["G", "G$"] {
            feed(&mut app, start);
            draw(&mut app);
            while app.scroll_hint() > 0 {
                let top = app.scroll_hint();
                wheel(&mut app, true);
                assert_eq!(app.scroll_hint(), top.saturating_sub(3), "{n} rows, from {start}: {:?}", app.buffer.cursor);
                let (now, row) = rows(&app);
                let (height, pad) = window(&app);
                assert!(row <= now + height - 1 - pad, "{n} rows, from {start}: the cursor is below the view");
            }
        }
    }
}

/// Lines drawn shorter off the cursor (their markers hidden): wheeled up
/// from the end of the last one, the cursor carried onto each line in turn
/// is drawn with its markers again, over more rows. The view still moves
/// every notch and gets to the top of the file; it stuck a row short of it.
#[test]
fn wheel_up_reaches_the_top_through_concealed_lines() {
    for mode in ["", "A", "v"] {
        let mut app = app_sized(&concealed(), W, H);
        draw(&mut app);
        feed(&mut app, "G$");
        feed(&mut app, mode);
        let mut screen = draw(&mut app);
        for _ in 0..100 {
            if app.scroll_hint() == 0 {
                break;
            }
            let top = app.scroll_hint();
            let next = wheel(&mut app, true);
            assert_ne!(next, screen, "{mode:?}: stuck at {:?}", rows(&app));
            // The lines it reveals are under the top: the rows above it
            // are as they were, so the view moves by three of them.
            assert_eq!(app.scroll_hint(), top.saturating_sub(3), "{mode:?}");
            screen = next;
        }
        assert_eq!(app.scroll_hint(), 0, "{mode:?}");
    }
}

/// The last line starts at the top even when revealing it changes its height.
#[test]
fn wheel_down_reaches_the_end_through_concealed_lines() {
    let mut app = app_sized(&concealed(), W, H);
    draw(&mut app);
    let mut screen = draw(&mut app);
    for _ in 0..100 {
        let next = wheel(&mut app, false);
        if next == screen {
            break;
        }
        screen = next;
    }
    let last = app.buffer.last_line();
    assert_eq!(app.buffer.cursor.line, last);
    let end = app.cache.borrow().line_rows(last).0;
    assert_eq!(app.scroll_hint(), end);
}

/// The matrix row at the top of the text area, laid out (`a₂₀`) or as
/// source (`a_{20}`).
fn top_matrix_row(screen: &[String]) -> Option<usize> {
    let row = screen.iter().find(|r| !r.trim().is_empty())?;
    let at = row.find('a')?;
    let digits: String = row[at + 1..]
        .chars()
        .skip_while(|c| *c == '_' || *c == '{')
        .map_while(|c| match c {
            '0'..='9' => Some(c),
            '₀'..='₉' => char::from_digit(c as u32 - '₀' as u32, 10),
            _ => None,
        })
        .collect();
    digits.parse().ok()
}

/// Wheeling up into a tall display block keeps the same part in view,
/// whether carrying the cursor reveals its source or keeps it laid out.
#[test]
fn wheel_up_into_a_tall_layout_keeps_the_view_on_it() {
    for reveal in ["cursor", "insert"] {
        let mut app = app_sized(&format!("intro\n\n{}\n\n{}", tall_math(30), lines("after", 3)), W, H);
        app.config.layout.reveal = reveal.into();
        draw(&mut app);
        feed(&mut app, "G");
        let mut screen = draw(&mut app);
        let block = 2..=35;
        for _ in 0..20 {
            let was = top_matrix_row(&screen);
            screen = wheel(&mut app, true);
            if block.contains(&app.buffer.cursor.line) {
                let (was, now) = (was.expect("the layout on top"), top_matrix_row(&screen).expect("the block on top"));
                assert_eq!(now, was - 3, "reveal={reveal}: {screen:#?}");
                assert_eq!(app.cache.borrow().is_concealed(2), reveal == "insert");
                break;
            }
        }
        assert!(block.contains(&app.buffer.cursor.line), "reveal={reveal}: never entered the block");
    }
}

#[test]
fn wheel_down_carries_the_cursor_into_a_tall_embed() {
    let dir = std::env::temp_dir().join(format!("shoin-wheel-tall-embed-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("host.md");
    std::fs::write(&file, format!("{}![[frag]]\n{}", lines("before", 10), lines("after", 10))).unwrap();
    std::fs::write(dir.join("frag.md"), lines("fragment", 30)).unwrap();
    for reveal in ["cursor", "insert"] {
        let mut config = Config::default();
        config.layout.reveal = reveal.into();
        let mut app = App::new(config, Some(file.clone()), None).unwrap();
        app.term_size = (W, 8);
        app.config.layout.padding_top = 0;
        app.config.layout.padding_bottom = 0;
        app.config.layout.line_spacing = 0;
        app.config.editor.scroll_off = 3;
        app.config.transclude.border = false;
        app.embed_mode = crate::transclude::Mode::Full;

        draw(&mut app);
        feed(&mut app, "10Gzt");
        draw(&mut app);
        assert_eq!(window(&app), (7, 3));
        assert_eq!(rows(&app), (6, 9));
        assert_eq!(app.cache.borrow().line_span(10).len(), 30);

        let indexes = app.cache.borrow().indexes();
        let (set, _) = wheel_set(&mut app, false);
        // Source on row 10 needs top 7 for padding. With the preview kept,
        // the cursor can follow the requested top 9 onto preview row 12.
        let (top, span, rebuilt) = if reveal == "cursor" { (7, 1, 1) } else { (9, 30, 0) };
        assert_eq!((set, rows(&app)), (top, (top, top + 3)), "reveal={reveal}");
        assert_eq!(app.cache.borrow().line_span(10).len(), span);
        assert_eq!(app.buffer.cursor.line, 10);
        assert_eq!(app.cache.borrow().indexes() - indexes, rebuilt);
        wheel(&mut app, false);
        assert!(app.scroll_hint() > set);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn wheel_down_uses_the_wrapped_start_column_of_a_long_plain_line() {
    let mut app = app_sized(&"a".repeat(8 * 1024 * 1024), W, H);
    app.buffer.syntax = crate::text::buffer::Syntax::PlainProse;
    app.config.editor.scroll_off = 0;
    feed(&mut app, "gg0");
    draw(&mut app);
    let col = app.cache.borrow().row(3).unwrap().start_col;
    frame::SOURCE_COL_SCANNED.with(|n| n.set(0));

    let start = Instant::now();
    app.on_mouse(MouseEvent { kind: MouseEventKind::ScrollDown, column: 10, row: 5, modifiers: KeyModifiers::NONE });
    eprintln!("8 MiB plain line, wheel handler: {:?}", start.elapsed());
    assert_eq!(app.buffer.cursor, Cursor::new(0, col));
    assert_eq!(app.scroll_hint(), 3);
    assert_eq!(frame::SOURCE_COL_SCANNED.with(|n| n.get()), 0);
}

fn ctrl_e(app: &mut App) {
    app.on_key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL));
    app.sync_after_input();
    draw(app);
}

#[test]
fn scroll_to_last_line() {
    for mouse in [false, true] {
        let mut app = app_sized(&lines("line", 50), W, 15);
        draw(&mut app);
        assert_eq!(window(&app).0, 10);
        feed(&mut app, "lll");
        for _ in 0..55 {
            if mouse {
                wheel(&mut app, false);
            } else {
                ctrl_e(&mut app);
            }
        }
        draw(&mut app);
        assert_eq!(rows(&app), (49, 49));
        assert_eq!(app.buffer.cursor.col, 3);
        feed(&mut app, "k");
        draw(&mut app);
        assert_eq!(rows(&app), (40, 48));
        feed(&mut app, "G");
        draw(&mut app);
        assert_eq!(rows(&app), (40, 49));
    }
}

#[test]
fn scroll_end_in_a_split_and_a_short_file() {
    let mut app = app_sized(&lines("short", 5), W, H);
    draw(&mut app);
    ctrl_e(&mut app);
    wheel(&mut app, false);
    assert_eq!(rows(&app), (0, 0));

    let mut app = app_sized(&lines("line", 20), W, 2 * H);
    feed(&mut app, ":split\r");
    draw(&mut app);
    for _ in 0..22 {
        ctrl_e(&mut app);
    }
    assert_eq!(rows(&app), (19, 19));
    wheel(&mut app, true);
    assert_eq!(rows(&app), (16, 19));
}

#[test]
fn scroll_end_on_wrapped_text_and_blocks() {
    for reveal in ["insert", "cursor"] {
        for tail in [
            paragraph("word", 4),
            tall_math(30),
            "| x | y |\n|---|---|\n| a | b |".into(),
            "```mermaid\ngraph TD\nA-->B\n```".into(),
        ] {
            let mut app = app_sized(&format!("{}\n{tail}", lines("line", 20)), W, H);
            app.config.layout.reveal = reveal.into();
            if tail.starts_with("```") {
                app.config.markdown.mermaid_renderer = Some("merman".into());
                *app.mermaid.get_mut() = crate::render::diagrams::Diagrams::stub(
                    |_| crate::render::mermaid::RenderState::Ready((0..30).map(|i| i.to_string()).collect()),
                    Default::default(),
                );
            }
            draw(&mut app);
            for _ in 0..25 {
                if app.mermaid.get_mut().complete() {
                    app.mermaid_revision += 1;
                    draw(&mut app);
                }
                wheel(&mut app, false);
            }
            let (first, last) = app.cache.borrow().line_rows(app.buffer.last_line());
            if reveal == "insert" && tail.starts_with("```") {
                assert_eq!(last - first + 1, 30);
            }
            let end = if tail.starts_with("word") { first } else { last };
            assert_eq!(rows(&app), (end, end), "{reveal}");
            ctrl_e(&mut app);
            assert_eq!(rows(&app), (end, end), "{reveal}");
        }
    }
}

#[test]
fn eof_margin_after_cursor_motion() {
    let mut app = app_sized(&(lines("line", 20) + &paragraph("word", 6)), W, 15);
    draw(&mut app);
    feed(&mut app, "G$");
    draw(&mut app);
    feed(&mut app, "0");
    draw(&mut app);
    assert_eq!(rows(&app), (17, 20));
}

#[test]
fn eof_margin_after_resize() {
    let mut app = app_sized(&lines("line", 20), W, 8);
    draw(&mut app);
    feed(&mut app, "G");
    draw(&mut app);
    app.absorb(CtEvent::Resize(W, H));
    draw(&mut app);
    assert_eq!(rows(&app), (5, 19));
}

#[test]
fn eof_insert_row_beyond_a_full_pane() {
    let mut app = app_sized(&lines("line", 10), W, 15);
    draw(&mut app);
    feed(&mut app, "i");
    for _ in 0..4 {
        wheel(&mut app, false);
    }
    assert_eq!(rows(&app), (10, 10));
}

fn at_eof(prefix: &str) -> App {
    let mut app = app_sized(&format!("{prefix}{}", lines("line", 50)), W, 2 * H);
    draw(&mut app);
    for _ in 0..60 {
        ctrl_e(&mut app);
    }
    assert_eq!(rows(&app).0, rows(&app).1);
    app
}

#[test]
fn eof_after_horizontal_motion() {
    let mut app = at_eof("");
    for keys in ["l", "h", "w", "b", "e", "$", "0", "^", "f4", "t9", "i", "\x1b", "v", "\x1b", "yy", "j", "G"] {
        feed(&mut app, keys);
        draw(&mut app);
        assert_eq!(rows(&app), (49, 49), "{keys:?}");
    }
}

#[test]
fn eof_after_leaving_and_returning_before_a_frame() {
    let mut app = at_eof("");
    feed(&mut app, "kj");
    draw(&mut app);
    assert_eq!(rows(&app), (45, 49));
}

#[test]
fn eof_after_typing_and_undo() {
    let mut app = at_eof("");
    feed(&mut app, "ix");
    draw(&mut app);
    assert_eq!(rows(&app), (46, 49));
    feed(&mut app, &"x".repeat(165));
    draw(&mut app);
    assert!(rows(&app).1 > 49);
    feed(&mut app, "\x1b");
    for _ in 0..5 {
        ctrl_e(&mut app);
    }
    assert_eq!(rows(&app).0, 49);
    feed(&mut app, "u");
    draw(&mut app);
    assert_eq!(rows(&app), (46, 49));
}

#[test]
fn eof_after_search() {
    let mut app = at_eof("");
    feed(&mut app, "/49\r");
    draw(&mut app);
    assert_eq!(app.buffer.cursor.col, 5);
    assert_eq!(rows(&app), (49, 49));
}

#[test]
fn eof_after_delete() {
    let mut app = at_eof("");
    for _ in 0..2 {
        app.absorb(CtEvent::Key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL)));
        draw(&mut app);
    }
    assert_eq!(rows(&app), (47, 49));
    feed(&mut app, "dd");
    draw(&mut app);
    assert_eq!(rows(&app), (45, 48));
}

#[test]
fn eof_after_fold() {
    let mut app = at_eof("# One\na\nb\n\n# Two\n");
    let before = rows(&app).1;
    let doc = &mut app.docs[0];
    let fold = crate::text::fold::candidates(&doc.buffer, &doc.blocks.kinds, 4, 0)[0];
    doc.folds.entry(app.focus_pane).or_default().close(fold, &doc.buffer);
    draw(&mut app);
    let (top, cursor) = rows(&app);
    assert!(cursor < before);
    assert_eq!(top + 3, cursor);
}

#[test]
fn eof_after_rewrap() {
    let mut app = at_eof(&(paragraph("word", 4) + "\n\n"));
    let before = rows(&app).1;
    app.absorb(CtEvent::Resize(W / 2, 2 * H));
    draw(&mut app);
    let (top, cursor) = rows(&app);
    assert!(cursor > before);
    assert_eq!(top + 3, cursor);
}

#[test]
fn eof_after_split_buffer_close() {
    let mut app = at_eof("");
    let original = app.focus_pane;
    let mut other = app_sized(&lines("next", 50), W, H);
    feed(&mut other, "G");
    app.docs.push(other.docs.pop().unwrap());
    app.split_pane(false);
    app.close_buffer(true);
    draw(&mut app);
    assert_eq!(app.layout.pane(original).unwrap().scroll.get(), rows(&app).0);
}

#[test]
fn eof_context_wrapped_motion() {
    let mut app = app_sized(&format!("{}{}", lines("line", 49), "word ".repeat(65).trim_end()), W, 15);
    draw(&mut app);
    assert_eq!(window(&app), (10, 3));
    for _ in 0..60 {
        ctrl_e(&mut app);
    }
    assert_eq!(rows(&app).0, 49);
    feed(&mut app, "$");
    draw(&mut app);
    assert_eq!(rows(&app), (49, 53));
    feed(&mut app, "0");
    draw(&mut app);
    assert_eq!(rows(&app), (49, 49));
}

#[test]
fn eof_context_fold_round_trip() {
    let mut app = at_eof("- item\n  continuation\n\n");
    let before = rows(&app).1;
    feed(&mut app, "zR");
    draw(&mut app);
    assert_eq!(rows(&app), (before, before));
    feed(&mut app, "zM");
    assert!(!app.folds().is_empty());
    feed(&mut app, "zR");
    assert!(app.folds().is_empty());
    draw(&mut app);
    assert_eq!(rows(&app), (before - 3, before));
}

#[test]
fn eof_landing_after_resize() {
    for change in ["resize", "width", "split", "height", "equalize", "close", "only"] {
        for redraw in [false, true] {
            let mut app = app_sized(&lines("line", 50), W, 15);
            draw(&mut app);
            for _ in 0..18 {
                wheel(&mut app, false);
            }
            assert_eq!(rows(&app), (49, 49));
            feed(&mut app, "gg");
            draw(&mut app);
            assert_eq!(window(&app).0, 10);
            if change == "resize" {
                app.absorb(CtEvent::Resize(W, 17));
                assert_eq!(window(&app).0, 12);
            } else if change == "width" {
                app.absorb(CtEvent::Resize(W / 2, 15));
            } else {
                app.split_pane(false);
                if matches!(change, "height" | "equalize") {
                    app.window_command('+');
                }
                match change {
                    "equalize" => app.window_command('='),
                    "close" => assert!(app.close_pane()),
                    "only" => app.only_pane(),
                    _ => {}
                }
            }
            let height = window(&app).0;
            if redraw {
                draw(&mut app);
            }
            feed(&mut app, "G");
            draw(&mut app);
            assert_eq!(rows(&app), (50 - height, 49), "{change}, redraw={redraw}");
        }
    }
}

/// One-based top lines captured with nvim --clean, scrolloff=3.
/// Each action starts with line 50 alone at the top.
#[test]
fn leaving_eof_as_neovim() {
    let mut mismatches = vec![];
    for (action, short, tall) in [
        ("k", 41, 46), ("kj", 41, 46), ("j", 50, 50), ("G", 50, 50),
        ("gg", 1, 1), ("ggG", 41, 16), ("gg redraw G", 41, 16), ("?30\r", 26, 13), ("?45\r", 41, 42),
        ("dd", 40, 46), ("undo dd", 41, 46), ("ix", 47, 47),
        ("Ctrl-y", 49, 49), ("Ctrl-y k", 46, 46), ("wheel up", 47, 47),
        ("12k", 34, 35), ("13k", 33, 16),
    ] {
        for (height, want) in [(10, short), (35, tall)] {
            let text: String = (1..=50).map(|i| format!("line {i}\n")).collect();
            let mut app = app_sized(&text, W, height + 5);
            draw(&mut app);
            for _ in 0..18 {
                wheel(&mut app, false);
            }
            assert_eq!(rows(&app), (49, 49));
            match action {
                "gg redraw G" => {
                    feed(&mut app, "gg");
                    draw(&mut app);
                    assert_eq!(rows(&app), (0, 0));
                    feed(&mut app, "G");
                }
                "undo dd" => {
                    feed(&mut app, "dd");
                    draw(&mut app);
                    feed(&mut app, "u");
                }
                "wheel up" => { wheel(&mut app, true); }
                "Ctrl-y" | "Ctrl-y k" => {
                    app.absorb(CtEvent::Key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL)));
                    draw(&mut app);
                    if action.ends_with('k') {
                        feed(&mut app, "k");
                    }
                }
                keys => feed(&mut app, keys),
            }
            draw(&mut app);
            let got = rows(&app).0 + 1;
            if got != want {
                mismatches.push((action, height, got, want));
            }
        }
    }
    assert!(mismatches.is_empty(), "(action, height, got, want): {mismatches:?}");
}

#[test]
fn eof_refill_counts_screen_rows() {
    for reveal in ["insert", "cursor"] {
        for tail in [paragraph("word", 4), tall_math(30)] {
            for height in [10, 11, 12, 35] {
                let mut app = app_sized(&format!("{}{tail}", lines("line", 50)), W, height + 5);
                app.config.layout.reveal = reveal.into();
                draw(&mut app);
                for _ in 0..30 {
                    wheel(&mut app, false);
                }
                let (top, cursor) = rows(&app);
                assert_eq!(top, cursor);
                feed(&mut app, "k");
                draw(&mut app);
                let (after, row) = rows(&app);
                let end = app.cache.borrow().line_rows(app.buffer.last_line()).1 + 1;
                let want = if height <= 11 { end - usize::from(height) } else { row - 3 };
                assert_eq!(after, want, "{reveal}, height {height}, {top} -> {row}");
            }
        }
    }
}

#[test]
fn ordinary_scroll_back_to_last_line() {
    let mut app = app_sized(&lines("line", 50), W, 15);
    draw(&mut app);
    feed(&mut app, "G");
    draw(&mut app);
    assert_eq!(rows(&app), (40, 49));
    app.absorb(CtEvent::Key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL)));
    draw(&mut app);
    assert_eq!(rows(&app), (39, 45));
    feed(&mut app, "G");
    draw(&mut app);
    assert_eq!(rows(&app), (40, 49));
}

/// Mix explicit scrolling with ordinary single-line steps, G, gg and 5k.
/// Only explicit scrolling can start a view past the last full screen.
#[test]
fn ordinary_scroll_matches_margin_rule() {
    let mut seed = 229_u32;
    for height in [10, 15, 35] {
        let mut app = app_sized(&lines("line", 50), W, height + 5);
        draw(&mut app);
        let (h, pad) = window(&app);
        let mut top = 0usize;
        for step in 0..250 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let action = (seed >> 16) % 10;
            match action {
                0..=2 => {
                    let down = action == 0 && top + 1 + pad <= 49;
                    top = if down { top + 1 } else { top.saturating_sub(1) };
                    let key = KeyCode::Char(if down { 'e' } else { 'y' });
                    app.absorb(CtEvent::Key(KeyEvent::new(key, KeyModifiers::CONTROL)));
                }
                3 | 4 => {
                    let down = action == 3 && top + 3 + pad <= 49;
                    top = if down { top + 3 } else { top.saturating_sub(3) };
                    wheel(&mut app, !down);
                }
                i => feed(&mut app, ["G", "gg", "k", "j", "5k"][i as usize - 5]),
            }
            draw(&mut app);
            let (got, row) = rows(&app);
            let full = 50 - h;
            if action >= 5 {
                if top + pad >= row + (h / 2 - 1) {
                    top = row.saturating_sub((h - 1) / 2).min(full);
                } else if top + pad > row {
                    top = row.saturating_sub(pad);
                } else if top < full {
                    top = top.max((row + pad + 1).saturating_sub(h)).min(full);
                }
            }
            assert_eq!(got, top, "height {h}, step {step}, action {action}");
        }
    }
}

/// One-based tops from Neovim 0.11.5 --clean -n, scrolloff=3.
/// Spaces separate frames. Columns are 10, 11, 12 and 35 text rows.
#[test]
fn cursor_placement_as_neovim() {
    let text: String = (1..=50).map(|i| match i {
        21 | 39 => "\n".into(),
        20 | 38 => format!("line {i} hit\n"),
        _ => format!("line {i}\n"),
    }).collect();
    let mut differences = vec![];
    for (keys, tops) in [
        ("G", [41, 40, 39, 16]),
        ("G gg", [1, 1, 1, 1]),
        ("20G", [16, 15, 14, 1]),
        ("46G", [41, 40, 39, 15]),
        ("14G", [8, 7, 6, 1]),
        ("15G", [9, 8, 7, 1]),
        ("16G", [11, 9, 8, 1]),
        ("17G", [12, 10, 9, 1]),
        ("18G", [13, 13, 10, 1]),
        ("19G", [15, 14, 13, 1]),
        ("G 38G", [34, 33, 35, 16]),
        ("G 40G", [36, 37, 37, 16]),
        ("G 41G", [38, 38, 38, 16]),
        ("G 42G", [39, 39, 39, 16]),
        ("G 44G", [41, 40, 39, 16]),
        ("G 45G", [41, 40, 39, 16]),
        ("G 46G", [41, 40, 39, 16]),
        ("G 4k k", [41, 40, 39, 16]),
        ("7G j", [2, 1, 1, 1]),
        ("19j", [16, 15, 14, 1]),
        ("G 19k", [27, 26, 26, 16]),
        ("/hit\r n", [34, 33, 33, 7]),
        ("/hit\r n N", [16, 15, 15, 7]),
        ("}", [17, 16, 15, 1]),
        ("G {", [35, 34, 36, 16]),
        ("G dd", [41, 40, 39, 16]),
        ("G dd u", [41, 40, 39, 16]),
        ("G o", [42, 41, 40, 17]),
        ("20G resize", [15, 14, 13, 1]),
        ("G resize", [39, 38, 37, 14]),
        ("j crossing", [2, 2, 2, 2]),
        ("k crossing", [40, 39, 38, 15]),
    ] {
        for (height, want) in [10, 11, 12, 35].into_iter().zip(tops) {
            let mut app = app_sized(&text, W, height + 5);
            draw(&mut app);
            let sequence = match keys {
                "j crossing" => format!("{}G j", height - 3),
                "k crossing" => format!("G {}G k", 54 - height),
                _ => keys.to_string(),
            };
            for step in sequence.split(' ') {
                if step == "resize" {
                    app.absorb(CtEvent::Resize(W, height + 7));
                } else {
                    feed(&mut app, step);
                }
                draw(&mut app);
            }
            let got = rows(&app).0 + 1;
            if got != want {
                differences.push((keys, height, got, want));
            }
        }
    }
    assert!(differences.is_empty(), "{differences:?}");
}

/// A four-row line at different positions relative to the cursor. Neovim
/// shows part of it at the bottom, but skips it if it cannot fit above.
#[test]
fn placement_with_wraps() {
    for reveal in ["insert", "cursor"] {
        for (wrapped, keys, first) in [
            (9, "7G", 1), (9, "8G", 3), (9, "9G", 6), (9, "10G", 7),
            (16, "20G", 17), (20, "20G", 17), (45, "G", 44), (50, "G", 44),
        ] {
            let text: String = (1..=50).map(|i| {
                if i == wrapped { "x".repeat(280) + "\n" } else { format!("line {i}\n") }
            }).collect();
            let mut app = app_sized(&text, W, 15);
            app.config.layout.reveal = reveal.into();
            draw(&mut app);
            assert_eq!(app.cache.borrow().line_span(wrapped - 1).len(), 4);
            feed(&mut app, keys);
            for _ in 0..2 {
                draw(&mut app);
                let top = rows(&app).0;
                assert_eq!(top, app.cache.borrow().line_rows(first - 1).0, "{reveal}, {wrapped}, {keys}");
            }
        }
    }
}

#[test]
fn placement_uses_configured_scroll_off() {
    for (off, keys, top) in [
        (0, "20G", 15), (1, "10G", 2), (5, "17G", 13), (999, "7G", 3),
        (6, "14G", 10), (5, "14G", 9), (7, "12G", 8), (999, "14G", 10), (6, "10G", 6),
        (999, "6G", 2), (6, "6G", 1), (5, "G 14G", 10), (6, "G 14G", 10),
    ] {
        let mut app = app_sized(&lines("line", 100), W, 15);
        app.config.editor.scroll_off = off;
        draw(&mut app);
        for step in keys.split(' ') {
            feed(&mut app, step);
            draw(&mut app);
        }
        assert_eq!(rows(&app).0 + 1, top, "{off}, {keys}");
        draw(&mut app);
        assert_eq!(rows(&app).0 + 1, top, "redraw {off}, {keys}");
    }
}

#[test]
fn placement_counts_drawn_rows() {
    let dir = std::env::temp_dir().join(format!("shoin-placement-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("frag.md"), lines("fragment", 30)).unwrap();
    for reveal in ["insert", "cursor"] {
        for tail in [
            tall_math(30),
            "| x | y |\n|---|---|\n| a | b |".into(),
            "```mermaid\ngraph TD\nA-->B\n```".into(),
            "![[frag]]".into(),
        ] {
            let file = dir.join("host.md");
            std::fs::write(&file, format!("{}\n{tail}", lines("line", 30))).unwrap();
            let mut config = Config::default();
            config.layout.reveal = reveal.into();
            let mut app = App::new(config, Some(file), None).unwrap();
            app.term_size = (W, 15);
            app.embed_mode = crate::transclude::Mode::Full;
            app.config.markdown.mermaid_renderer = Some("merman".into());
            *app.mermaid.get_mut() = crate::render::diagrams::Diagrams::stub(
                |_| crate::render::mermaid::RenderState::Ready(lines("row", 30).lines().map(String::from).collect()),
                Default::default(),
            );
            draw(&mut app);
            for _ in 0..2 {
                feed(&mut app, "G");
                draw(&mut app);
                if app.mermaid.get_mut().complete() {
                    app.mermaid_revision += 1;
                    draw(&mut app);
                }
            }
            let end = app.cache.borrow().line_rows(app.buffer.last_line()).1;
            assert_eq!(rows(&app), (end - 9, end), "{reveal}, {tail}");
            feed(&mut app, "15k");
            draw(&mut app);
            let (top, cursor) = rows(&app);
            assert_eq!(cursor - top, 4, "{reveal}, {tail}");
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// Neovim 0.11.5 tops after an EOF edit, undo and redo. Test each
/// following motion independently, including G when already on the last line.
#[test]
fn eof_edit_placement_as_neovim() {
    let text: String = (1..=50).map(|i| match i {
        21 | 39 => "\n".into(),
        _ => format!("line {i}\n"),
    }).collect();
    let full = [41, 40, 39, 16];
    let mut differences = vec![];
    for (edit, lines, edited, undone, redone) in [
        ("G dd", 49, full, full, full),
        ("G 3dd", 50, full, full, full), // No second line to delete.
        ("G dd dd", 48, full, full, full),
        (":$d\r", 49, [40, 39, 38, 15], full, full),
        ("G :$d\r", 49, full, full, full),
        ("G k J", 49, full, full, full),
        ("G dap", 38, [29, 28, 35, 16], [33, 32, 35, 16], [33, 32, 35, 16]),
    ] {
        for (stage, tops) in [edited, undone, redone].into_iter().enumerate() {
            for (height, top) in [10, 11, 12, 35].into_iter().zip(tops) {
                for motion in ["", "j", "k", "G"] {
                    let mut app = test_support::app_with_clean_history(&text);
                    app.term_size = (W, height + 5);
                    draw(&mut app);
                    for step in edit.split(' ') {
                        feed(&mut app, step);
                        draw(&mut app);
                    }
                    if stage >= 1 {
                        feed(&mut app, "u");
                        draw(&mut app);
                    }
                    if stage == 2 {
                        app.on_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL));
                        app.sync_after_input();
                        draw(&mut app);
                    }
                    feed(&mut app, motion);
                    draw(&mut app);
                    let want = match (edit, stage, height, motion) {
                        ("G dap", 1, 10 | 11, "j") => top + 1,
                        ("G dap", 1, _, "G") => 51 - usize::from(height),
                        ("G dap", 0 | 2, 12, "k") => top - 1,
                        _ => top,
                    };
                    let count = if stage != 1 { lines } else if edit == "G dd dd" { 49 } else { 50 };
                    let got = (rows(&app).0 + 1, app.buffer.last_line() + 1);
                    if got != (want, count) {
                        differences.push((edit, stage, height, motion, got, want, count));
                    }
                }
            }
        }
    }
    assert!(differences.is_empty(), "{differences:?}");
}

#[test]
fn placement_in_one_batch() {
    for (keys, remaining) in [("Gdd", 49), ("ggGdd", 49), ("Gdddd", 48)] {
        let mut app = app_sized(&lines("line", 50), W, 15);
        draw(&mut app);
        let mut events = keys.chars().map(|c| CtEvent::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE))).peekable();
        while events.peek().is_some() {
            app.absorb_batch(&mut || Ok(events.next())).unwrap();
            draw(&mut app);
        }
        assert_eq!((rows(&app).0 + 1, app.buffer.last_line() + 1), (41, remaining), "{keys}");
    }
}

#[test]
fn placement_repeat_cost() {
    let mut app = app_sized(&lines("line", 20_000), W, 15);
    app.config.layout.reveal = "cursor".into();
    draw(&mut app);
    let before = app.cache.borrow().indexes();
    let mut events = (0..2000).map(|_| CtEvent::Key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE))).peekable();
    let start = Instant::now();
    while events.peek().is_some() {
        app.absorb_batch(&mut || Ok(events.next())).unwrap();
    }
    draw(&mut app);
    let elapsed = start.elapsed();
    let indexes = app.cache.borrow().indexes() - before;
    eprintln!("2000 j: {elapsed:?}, {indexes} indexes");
    assert_eq!(app.buffer.cursor.line, 2000);
    assert!(indexes <= 3);
    assert!(elapsed < Duration::from_secs(2));
}

#[test]
fn placement_batch_matches_frames() {
    let mut seed = 231u32;
    let mut random = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        seed >> 16
    };
    for reveal in ["cursor", "insert"] {
        let make = || {
            let text = lines("line", 80)
                .replace("line 35", &"**long** ".repeat(32))
                .replace("line 48", "$$\nx^2\n$$");
            let mut app = app_sized(&text, W, 15);
            app.config.layout.reveal = reveal.into();
            feed(&mut app, "20G");
            draw(&mut app);
            app
        };
        let (mut batch, mut single) = (make(), make());
        let keys = |s: &str| s.chars().map(|c| CtEvent::Key(KeyEvent::new(
            if c == '\r' { KeyCode::Enter } else { KeyCode::Char(c) }, KeyModifiers::NONE
        ))).collect::<Vec<_>>();
        let commands = ["j", "k", "w", "G", "gg", "20G", "Gdd", "GkJ", "G:d\r", "u",
            "H", "M", "L", "zt", "zz", "zb", "15j", "jjjjkk", "/line\r", "nnn",
            "3H", "2L", "dH", "yL", "Vjd", "5", "2", "$"];
        for i in 0..52 {
            let mut events = Vec::new();
            if i == 0 {
                events.extend(keys("j"));
                events.push(CtEvent::Resize(W, 25));
            } else if i == 50 {
                events.extend(keys("gg3"));
                events.push(CtEvent::Key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL)));
                events.push(CtEvent::Resize(W, 17));
                events.extend(keys(":sp\r:only\r"));
            } else if i == 51 {
                events.extend(keys("36Gzt4l"));
                for c in ['e', 'y'] {
                    events.push(CtEvent::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)));
                }
            } else {
                for _ in 0..6 {
                    match random() % 10 {
                        0 => events.push(CtEvent::Resize(W, 15 + (random() % 12) as u16)),
                        1 | 2 => events.push(CtEvent::Mouse(MouseEvent {
                            kind: [MouseEventKind::ScrollUp, MouseEventKind::ScrollDown,
                                MouseEventKind::Down(MouseButton::Left)][random() as usize % 3],
                            column: 10, row: 2 + (random() % 9) as u16, modifiers: KeyModifiers::NONE,
                        })),
                        3 | 4 => events.push(CtEvent::Key(KeyEvent::new(
                            KeyCode::Char(['e','y','d','u','f','b','r','d','u','f','b'][random() as usize % 11]), KeyModifiers::CONTROL))),
                        _ => events.extend(keys(commands[random() as usize % commands.len()])),
                    }
                }
            }
            for event in &events {
                single.absorb(event.clone());
                draw(&mut single);
            }
            let mut queue = events.iter().cloned().peekable();
            while queue.peek().is_some() {
                batch.absorb_batch(&mut || Ok(queue.next())).unwrap();
                draw(&mut batch);
            }
            let state = |a: &App| (rows(a), a.buffer.cursor, a.buffer.last_line(), a.term_size);
            assert_eq!(state(&batch), state(&single), "{reveal} {i} {events:?}");
        }
    }
}

/// One page or screen step of a Neovim sequence: `C-x` is Ctrl-x,
/// `resize:+n` makes the pane `n` text rows taller than `height`, anything
/// else is typed.
fn page_step(app: &mut App, height: u16, step: &str) {
    if let Some(c) = step.strip_prefix("C-") {
        let c = c.chars().next().unwrap();
        app.absorb(CtEvent::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)));
        app.sync_after_input();
    } else if let Some(n) = step.strip_prefix("resize:") {
        let w = app.term_size.0;
        app.absorb(CtEvent::Resize(w, (height + 5).checked_add_signed(n.parse().unwrap()).unwrap()));
        app.sync_after_input();
    } else {
        feed(app, step);
    }
}

/// The text the page tables were measured on: 50 lines, blank at 21
/// and 39, `hit` on 20 and 38.
fn fifty() -> String {
    (1..=50).map(|i| match i {
        21 | 39 => "\n".into(),
        20 | 38 => format!("line {i} hit\n"),
        _ => format!("line {i}\n"),
    }).collect()
}

/// Run `keys` from a fresh view at each of the four heights and return
/// (top line, cursor line, cursor screen row, cursor column), one-based
/// as Neovim's `line('w0')`, `line('.')`, `winline()` and `col('.')`.
fn page_run(text: &str, width: u16, height: u16, keys: &str, setup: impl Fn(&mut App)) -> (usize, usize, usize, usize) {
    let mut app = app_sized(text, width, height + 5);
    setup(&mut app);
    draw(&mut app);
    for step in keys.split(' ') {
        page_step(&mut app, height, step);
        draw(&mut app);
    }
    let (top, row) = rows(&app);
    let line = app.cache.borrow().row(top).unwrap().line();
    (line + 1, app.buffer.cursor.line + 1, row - top + 1, app.buffer.cursor.col + 1)
}

/// `Ctrl-d` `Ctrl-u` `Ctrl-f` `Ctrl-b` `H` `M` `L` against Neovim 0.11.5
/// (`nvim --clean -n`, scrolloff=3): top line, cursor line, cursor screen
/// row and column at 10, 11, 12 and 35 text rows, from the top, the
/// middle and the end, with counts, and from the EOF view `Ctrl-e` opens.
#[test]
fn page_motions_as_neovim() {
    let text = fifty();
    let mut differences = vec![];
    for (keys, want) in [
        ("C-d", [(6, 9, 4, 1), (6, 9, 4, 1), (7, 10, 4, 1), (16, 19, 4, 1)]),
        ("C-d C-d", [(11, 14, 4, 1), (11, 14, 4, 1), (13, 16, 4, 1), (16, 36, 21, 1)]),
        ("3 C-d", [(4, 7, 4, 1), (4, 7, 4, 1), (4, 7, 4, 1), (4, 7, 4, 1)]),
        ("3 C-d C-d", [(7, 10, 4, 1), (7, 10, 4, 1), (7, 10, 4, 1), (7, 10, 4, 1)]),
        ("20G C-d", [(21, 25, 5, 1), (20, 25, 6, 1), (20, 26, 7, 1), (16, 37, 22, 1)]),
        ("40G C-d", [(41, 45, 5, 1), (40, 45, 6, 1), (39, 46, 8, 1), (16, 50, 35, 1)]),
        ("44G C-d", [(41, 49, 9, 1), (40, 49, 10, 1), (39, 50, 12, 1), (16, 50, 35, 1)]),
        ("G C-d", [(41, 50, 10, 1), (40, 50, 11, 1), (39, 50, 12, 1), (16, 50, 35, 1)]),
        ("45G C-d C-d", [(41, 50, 10, 1), (40, 50, 11, 1), (39, 50, 12, 1), (16, 50, 35, 1)]),
        ("100 C-d", [(11, 14, 4, 1), (12, 15, 4, 1), (13, 16, 4, 1), (16, 36, 21, 1)]),
        ("C-d C-d C-d C-d C-d C-d C-d C-d C-d", [(41, 49, 9, 1), (40, 49, 10, 1), (39, 50, 12, 1), (16, 50, 35, 1)]),
        ("$ C-d", [(6, 9, 4, 6), (6, 9, 4, 6), (7, 10, 4, 7), (16, 19, 4, 7)]),
        ("4l C-d", [(6, 9, 4, 5), (6, 9, 4, 5), (7, 10, 4, 5), (16, 19, 4, 5)]),
        ("G C-u", [(36, 42, 7, 1), (35, 42, 8, 1), (33, 41, 9, 1), (1, 32, 32, 1)]),
        ("G C-u C-u", [(31, 37, 7, 1), (30, 37, 8, 1), (27, 35, 9, 1), (1, 15, 15, 1)]),
        ("G 3 C-u", [(38, 44, 7, 1), (37, 44, 8, 1), (36, 44, 9, 1), (13, 44, 32, 1)]),
        ("G 3 C-u C-u", [(35, 41, 7, 1), (34, 41, 8, 1), (33, 41, 9, 1), (10, 41, 32, 1)]),
        ("20G C-u", [(11, 15, 5, 1), (10, 15, 6, 1), (8, 14, 7, 1), (1, 3, 3, 1)]),
        ("C-u", [(1, 1, 1, 1), (1, 1, 1, 1), (1, 1, 1, 1), (1, 1, 1, 1)]),
        ("5G C-u", [(1, 1, 1, 1), (1, 1, 1, 1), (1, 1, 1, 1), (1, 1, 1, 1)]),
        ("8G C-u", [(1, 3, 3, 1), (1, 3, 3, 1), (1, 2, 2, 1), (1, 1, 1, 1)]),
        ("G 3 C-u C-d", [(41, 47, 7, 1), (40, 47, 8, 1), (39, 47, 9, 1), (16, 47, 32, 1)]),
        ("C-f", [(9, 12, 4, 1), (10, 13, 4, 1), (11, 14, 4, 1), (34, 37, 4, 1)]),
        ("C-f C-f", [(17, 20, 4, 1), (19, 22, 4, 1), (21, 24, 4, 1), (50, 50, 1, 1)]),
        ("2 C-f", [(17, 20, 4, 1), (19, 22, 4, 1), (21, 24, 4, 1), (50, 50, 1, 1)]),
        ("20G C-f", [(24, 27, 4, 1), (24, 27, 4, 1), (24, 27, 4, 1), (34, 37, 4, 1)]),
        ("C-f C-f C-f C-f C-f C-f", [(50, 50, 1, 1), (50, 50, 1, 1), (50, 50, 1, 1), (50, 50, 1, 1)]),
        ("G C-f", [(50, 50, 1, 1), (50, 50, 1, 1), (50, 50, 1, 1), (50, 50, 1, 1)]),
        ("40G C-f", [(44, 47, 4, 1), (44, 47, 4, 1), (45, 48, 4, 1), (42, 45, 4, 1)]),
        ("44G C-f", [(48, 50, 3, 1), (48, 50, 3, 1), (50, 50, 1, 1), (46, 49, 4, 1)]),
        ("4l C-f", [(9, 12, 4, 5), (10, 13, 4, 5), (11, 14, 4, 5), (34, 37, 4, 5)]),
        ("G C-b", [(33, 39, 7, 1), (31, 38, 8, 1), (29, 37, 9, 1), (1, 32, 32, 1)]),
        ("G C-b C-b", [(25, 31, 7, 1), (22, 29, 8, 1), (19, 27, 9, 1), (1, 32, 32, 1)]),
        ("G 2 C-b", [(25, 31, 7, 1), (22, 29, 8, 1), (19, 27, 9, 1), (1, 32, 32, 1)]),
        ("20G C-b", [(8, 14, 7, 1), (6, 13, 8, 1), (4, 12, 9, 1), (1, 20, 20, 1)]),
        ("C-b", [(1, 1, 1, 1), (1, 1, 1, 1), (1, 1, 1, 1), (1, 1, 1, 1)]),
        ("C-f C-b", [(1, 7, 7, 1), (1, 8, 8, 1), (1, 9, 9, 1), (1, 32, 32, 1)]),
        ("15G C-b", [(1, 7, 7, 1), (1, 8, 8, 1), (1, 9, 9, 1), (1, 15, 15, 1)]),
        ("G C-b C-f", [(41, 44, 4, 1), (40, 43, 4, 1), (39, 42, 4, 1), (34, 37, 4, 1)]),
        ("8G C-b", [(1, 7, 7, 1), (1, 8, 8, 1), (1, 8, 8, 1), (1, 8, 8, 1)]),
        ("H", [(1, 1, 1, 1), (1, 1, 1, 1), (1, 1, 1, 1), (1, 1, 1, 1)]),
        ("3H", [(1, 3, 3, 1), (1, 3, 3, 1), (1, 3, 3, 1), (1, 3, 3, 1)]),
        ("20G H", [(16, 19, 4, 1), (15, 18, 4, 1), (14, 17, 4, 1), (1, 1, 1, 1)]),
        ("20G 3H", [(16, 19, 4, 1), (15, 18, 4, 1), (14, 17, 4, 1), (1, 3, 3, 1)]),
        ("G H", [(41, 44, 4, 1), (40, 43, 4, 1), (39, 42, 4, 1), (16, 19, 4, 1)]),
        ("G 5H", [(41, 45, 5, 1), (40, 44, 5, 1), (39, 43, 5, 1), (16, 20, 5, 1)]),
        ("20G 30H", [(16, 22, 7, 1), (15, 22, 8, 1), (14, 22, 9, 1), (1, 30, 30, 1)]),
        ("4H", [(1, 4, 4, 1), (1, 4, 4, 1), (1, 4, 4, 1), (1, 4, 4, 1)]),
        ("5H", [(1, 5, 5, 1), (1, 5, 5, 1), (1, 5, 5, 1), (1, 5, 5, 1)]),
        ("L", [(1, 7, 7, 1), (1, 8, 8, 1), (1, 9, 9, 1), (1, 32, 32, 1)]),
        ("3L", [(1, 7, 7, 1), (1, 8, 8, 1), (1, 9, 9, 1), (1, 32, 32, 1)]),
        ("20G L", [(16, 22, 7, 1), (15, 22, 8, 1), (14, 22, 9, 1), (1, 32, 32, 1)]),
        ("20G 3L", [(16, 22, 7, 1), (15, 22, 8, 1), (14, 22, 9, 1), (1, 32, 32, 1)]),
        ("G L", [(41, 50, 10, 1), (40, 50, 11, 1), (39, 50, 12, 1), (16, 50, 35, 1)]),
        ("G 3L", [(41, 48, 8, 1), (40, 48, 9, 1), (39, 48, 10, 1), (16, 48, 33, 1)]),
        ("20G 30L", [(16, 19, 4, 1), (15, 18, 4, 1), (14, 17, 4, 1), (1, 6, 6, 1)]),
        ("M", [(1, 5, 5, 1), (1, 6, 6, 1), (1, 6, 6, 1), (1, 18, 18, 1)]),
        ("20G M", [(16, 20, 5, 1), (15, 20, 6, 1), (14, 19, 6, 1), (1, 18, 18, 1)]),
        ("G M", [(41, 45, 5, 1), (40, 45, 6, 1), (39, 44, 6, 1), (16, 33, 18, 1)]),
        ("$ 20G H", [(16, 19, 4, 7), (15, 18, 4, 7), (14, 17, 4, 7), (1, 1, 1, 6)]),
        ("G C-e C-e C-e C-e C-e j j C-d", [(46, 50, 5, 1), (45, 50, 6, 1), (44, 50, 7, 1), (21, 50, 30, 1)]),
        ("G C-e C-e C-e C-e C-e j j C-u", [(41, 45, 5, 1), (40, 45, 6, 1), (38, 44, 7, 1), (4, 33, 30, 1)]),
        ("G C-e C-e C-e C-e C-e j j C-f", [(50, 50, 1, 1), (50, 50, 1, 1), (50, 50, 1, 1), (50, 50, 1, 1)]),
        ("G C-e C-e C-e C-e C-e j j C-b", [(38, 44, 7, 1), (36, 43, 8, 1), (34, 42, 9, 1), (1, 32, 32, 1)]),
        ("G C-e C-e C-e C-e C-e j j H", [(46, 49, 4, 1), (45, 48, 4, 1), (44, 47, 4, 1), (21, 24, 4, 1)]),
        ("G C-e C-e C-e C-e C-e j j M", [(46, 49, 4, 1), (45, 48, 4, 1), (44, 47, 4, 1), (21, 35, 15, 1)]),
        ("G C-e C-e C-e C-e C-e j j L", [(46, 50, 5, 1), (45, 50, 6, 1), (44, 50, 7, 1), (21, 50, 30, 1)]),
        ("G C-e C-e C-e C-e C-e j j 3 C-u", [(43, 47, 5, 1), (42, 47, 6, 1), (41, 47, 7, 1), (18, 47, 30, 1)]),
        ("G C-e j j C-d", [(42, 50, 9, 1), (41, 50, 10, 1), (40, 50, 11, 1), (17, 50, 34, 1)]),
        ("G C-e j j C-u", [(37, 43, 7, 1), (36, 43, 8, 1), (34, 42, 9, 1), (1, 32, 32, 1)]),
        ("G C-e j j C-f", [(50, 50, 1, 1), (50, 50, 1, 1), (50, 50, 1, 1), (50, 50, 1, 1)]),
        ("G C-e j j C-b", [(34, 40, 7, 1), (32, 39, 8, 1), (30, 38, 9, 1), (1, 32, 32, 1)]),
        ("G C-e j j L", [(42, 50, 9, 1), (41, 50, 10, 1), (40, 50, 11, 1), (17, 50, 34, 1)]),
        ("G C-e C-e C-e C-e C-e j j 2H", [(46, 49, 4, 1), (45, 48, 4, 1), (44, 47, 4, 1), (21, 24, 4, 1)]),
        ("3 C-d resize:+2 gg C-d", [(7, 10, 4, 1), (7, 10, 4, 1), (8, 11, 4, 1), (14, 19, 6, 1)]),
        ("3 C-d gg C-d", [(4, 7, 4, 1), (4, 7, 4, 1), (4, 7, 4, 1), (4, 7, 4, 1)]),
        ("3 C-d resize:+2 resize:+0 gg C-d", [(6, 9, 4, 1), (6, 9, 4, 1), (7, 10, 4, 1), (16, 19, 4, 1)]),
        ("1 C-d C-d", [(3, 6, 4, 1), (3, 6, 4, 1), (3, 6, 4, 1), (3, 6, 4, 1)]),
    ] {
        for (height, want) in [10, 11, 12, 35].into_iter().zip(want) {
            let got = page_run(&text, W, height, keys, |_| {});
            if got != want {
                differences.push((keys, height, got, want));
            }
        }
    }
    assert!(differences.is_empty(), "(keys, height, got, want)\n{}",
        differences.iter().map(|d| format!("{d:?}")).collect::<Vec<_>>().join("\n"));
}

/// Neovim sets 'scroll' back to half the height whenever a window's
/// height changes (`win_new_height`), even when it comes back to what it
/// was: a count to `Ctrl-d` does not outlive a split, a `:resize`, a
/// `Ctrl-w =` or zen mode that puts the height back.
#[test]
fn a_height_change_resets_the_half_page_as_neovim() {
    let text = fifty();
    let mut differences = vec![];
    for height in [10, 11, 12, 35] {
        let plain = page_run(&text, W, height, "C-d", |_| {});
        let split = page_run(&text, W, height, "3 C-d :sp\r C-w w :only\r gg C-d", |_| {});
        if split != plain {
            differences.push(("split, only", height, split, plain));
        }
        // Zen hides the status row and gives it back, as 'laststatus'.
        let zen = page_run(&text, W, height, "3 C-d :zen\r :zen\r gg C-d", |_| {});
        if zen != plain {
            differences.push(("zen, zen", height, zen, plain));
        }
    }
    // Tall enough that `Ctrl-w +` grows the split's text.
    for height in [20, 35] {
        let half = page_run(&text, W, height, ":sp\r C-w w gg C-d", |_| {});
        for keys in [":sp\r C-w w 3 C-d C-w + C-w - gg C-d", ":sp\r C-w w 3 C-d C-w + C-w = gg C-d"] {
            let got = page_run(&text, W, height, keys, |_| {});
            if got != half {
                differences.push((keys, height, got, half));
            }
        }
    }
    assert!(differences.is_empty(), "(keys, height, got, want)\n{}",
        differences.iter().map(|d| format!("{d:?}")).collect::<Vec<_>>().join("\n"));
}

/// A closed pane's 'scroll' goes with it.
#[test]
fn a_closed_pane_drops_its_half_page() {
    let mut app = app_sized(&fifty(), W, 30);
    draw(&mut app);
    feed(&mut app, ":sp\r");
    page_step(&mut app, 25, "3");
    page_step(&mut app, 25, "C-d");
    let gone = app.focus_pane;
    assert!(app.half_page.borrow().contains_key(&gone));
    feed(&mut app, ":close\r");
    assert!(!app.half_page.borrow().contains_key(&gone));
    feed(&mut app, ":sp\r");
    page_step(&mut app, 25, "3");
    page_step(&mut app, 25, "C-d");
    let gone = app.focus_pane;
    page_step(&mut app, 25, "C-w");
    feed(&mut app, "w:only\r");
    assert!(!app.half_page.borrow().contains_key(&gone));
}

/// `dH` `yL` and the rest under an operator, which Neovim does not
/// correct for scrolloff, and `d` with a page motion, which it refuses.
/// The last value is the line count after.
#[test]
fn page_operators_as_neovim() {
    let text = fifty();
    let mut differences = vec![];
    for (keys, want) in [
        ("20G dH", [(13, 16, 4, 45), (12, 15, 4, 44), (11, 14, 4, 43), (1, 1, 1, 30)]),
        ("20G d3H", [(15, 18, 4, 47), (14, 17, 4, 46), (13, 16, 4, 45), (1, 3, 3, 32)]),
        ("20G yL P", [(16, 20, 5, 56), (15, 20, 6, 56), (14, 20, 7, 56), (1, 20, 20, 66)]),
        ("20G dL", [(16, 20, 5, 44), (15, 20, 6, 44), (14, 20, 7, 44), (1, 20, 20, 34)]),
        ("20G dM", [(16, 20, 5, 49), (15, 20, 6, 49), (14, 19, 6, 48), (1, 18, 18, 47)]),
        ("20G d C-d", [(16, 20, 5, 50), (15, 20, 6, 50), (14, 20, 7, 50), (1, 20, 20, 50)]),
        ("20G d C-f", [(16, 20, 5, 50), (15, 20, 6, 50), (14, 20, 7, 50), (1, 20, 20, 50)]),
        ("G dH", [(31, 40, 10, 40), (29, 39, 11, 39), (35, 38, 4, 38), (12, 15, 4, 15)]),
        ("20G V H d", [(16, 19, 4, 48), (15, 18, 4, 47), (14, 17, 4, 46), (1, 1, 1, 30)]),
        ("20G v L d", [(16, 20, 5, 48), (15, 20, 6, 48), (14, 20, 7, 48), (1, 20, 20, 38)]),
        ("20G V C-d d", [(16, 20, 5, 44), (17, 20, 4, 44), (17, 20, 4, 43), (16, 20, 5, 32)]),
        ("20G V C-f d", [(16, 20, 5, 42), (15, 20, 6, 42), (15, 20, 6, 42), (1, 20, 20, 32)]),
    ] {
        for (height, want) in [10, 11, 12, 35].into_iter().zip(want) {
            let mut app = app_sized(&text, W, height + 5);
            draw(&mut app);
            for step in keys.split(' ') {
                page_step(&mut app, height, step);
                draw(&mut app);
            }
            let (top, row) = rows(&app);
            let line = app.cache.borrow().row(top).unwrap().line();
            let got = (line + 1, app.buffer.cursor.line + 1, row - top + 1, app.buffer.last_line() + 1);
            if got != want {
                differences.push((keys, height, got, want));
            }
        }
    }
    assert!(differences.is_empty(), "(keys, height, got, want)\n{}",
        differences.iter().map(|d| format!("{d:?}")).collect::<Vec<_>>().join("\n"));
}

/// Long lines, wrapped at 80 columns in both editors: `wrap8` has a
/// four-row line 8; `wrapmix` four, five, three and four rows at 12, 20,
/// 30 and 46. Neovim scrolls by screen rows, then whole lines.
#[test]
fn page_motions_on_wrapped_lines_as_neovim() {
    let make = |long: &[(usize, usize)]| -> String {
        (1..=50).map(|i| match long.iter().find(|(l, _)| *l == i) {
            Some((_, n)) => "abcdefghij".repeat(40)[..*n].to_string() + "\n",
            None => format!("line {i}\n"),
        }).collect()
    };
    let wrap8 = make(&[(8, 300)]);
    let wrapmix = make(&[(12, 300), (20, 390), (30, 200), (46, 300)]);
    let mut differences = vec![];
    for (file, keys, want) in [
        ("wrap8", "C-d", [(6, 9, 7, 1), (6, 9, 7, 1), (7, 9, 6, 1), (15, 18, 4, 1)]),
        ("wrap8", "C-d C-d", [(9, 12, 4, 1), (8, 12, 8, 1), (10, 15, 6, 1), (16, 35, 20, 1)]),
        ("wrap8", "C-d C-d C-d", [(14, 17, 4, 1), (10, 17, 8, 1), (16, 21, 6, 1), (16, 50, 35, 1)]),
        ("wrap8", "2 C-d", [(3, 6, 4, 1), (3, 6, 4, 1), (3, 6, 4, 1), (3, 6, 4, 1)]),
        ("wrap8", "2 C-d C-d", [(5, 8, 4, 1), (5, 8, 4, 1), (5, 8, 4, 1), (5, 8, 4, 1)]),
        ("wrap8", "3 C-d C-d C-d", [(8, 11, 7, 7), (8, 11, 7, 7), (8, 11, 7, 7), (8, 11, 7, 7)]),
        ("wrap8", "C-f", [(8, 9, 5, 1), (8, 9, 5, 1), (8, 9, 5, 1), (31, 34, 4, 1)]),
        ("wrap8", "C-f C-f", [(13, 16, 4, 1), (14, 17, 4, 1), (15, 18, 4, 1), (50, 50, 1, 1)]),
        ("wrap8", "G C-u", [(36, 42, 7, 1), (35, 42, 8, 1), (33, 41, 9, 1), (2, 30, 32, 1)]),
        ("wrap8", "G C-u C-u", [(31, 37, 7, 1), (30, 37, 8, 1), (27, 35, 9, 1), (1, 13, 16, 1)]),
        ("wrap8", "G C-u C-u C-u C-u C-u C-u C-u C-u", [(7, 10, 7, 1), (3, 7, 5, 6), (1, 1, 1, 1), (1, 1, 1, 1)]),
        ("wrap8", "G C-b", [(33, 39, 7, 1), (31, 38, 8, 1), (29, 37, 9, 1), (1, 29, 32, 1)]),
        ("wrap8", "G C-b C-b C-b C-b", [(9, 15, 7, 1), (7, 11, 8, 1), (2, 7, 6, 1), (1, 29, 32, 1)]),
        ("wrap8", "H", [(1, 1, 1, 1), (1, 1, 1, 1), (1, 1, 1, 1), (1, 1, 1, 1)]),
        ("wrap8", "L", [(1, 4, 4, 1), (1, 7, 7, 1), (1, 7, 7, 1), (1, 29, 32, 1)]),
        ("wrap8", "M", [(1, 4, 4, 1), (1, 6, 6, 1), (1, 6, 6, 1), (1, 15, 18, 1)]),
        ("wrap8", "3L", [(1, 4, 4, 1), (1, 6, 6, 1), (1, 7, 7, 1), (1, 29, 32, 1)]),
        ("wrap8", "5G C-d", [(6, 9, 7, 6), (6, 9, 7, 6), (7, 9, 6, 6), (15, 19, 5, 1)]),
        ("wrap8", "6G C-d", [(6, 9, 7, 6), (6, 9, 7, 6), (7, 9, 6, 1), (15, 20, 6, 1)]),
        ("wrap8", "8G C-d", [(8, 9, 5, 1), (8, 9, 5, 1), (8, 10, 6, 1), (15, 22, 8, 1)]),
        ("wrap8", "8G 100l C-d", [(8, 10, 6, 7), (8, 10, 6, 7), (8, 11, 7, 7), (15, 23, 9, 7)]),
        ("wrap8", "8G 170l C-d", [(8, 11, 7, 7), (8, 11, 7, 7), (8, 12, 8, 7), (15, 24, 10, 7)]),
        ("wrap8", "8G $ C-d", [(9, 12, 4, 7), (8, 12, 8, 7), (8, 13, 9, 7), (15, 25, 11, 7)]),
        ("wrap8", "12G C-u", [(7, 9, 6, 6), (3, 7, 5, 6), (1, 7, 7, 6), (1, 1, 1, 1)]),
        ("wrap8", "12G 5l C-u", [(7, 9, 6, 6), (3, 7, 5, 6), (1, 7, 7, 6), (1, 1, 1, 6)]),
        ("wrap8", "10G C-u", [(2, 7, 6, 1), (1, 7, 7, 1), (1, 7, 7, 1), (1, 1, 1, 1)]),
        ("wrap8", "13G zt H", [(10, 13, 4, 1), (10, 13, 4, 1), (10, 13, 4, 1), (10, 13, 4, 1)]),
        ("wrap8", "13G zt L", [(10, 16, 7, 1), (10, 17, 8, 1), (10, 18, 9, 1), (10, 41, 32, 1)]),
        ("wrap8", "13G zt M", [(10, 14, 5, 1), (10, 15, 6, 1), (10, 15, 6, 1), (10, 27, 18, 1)]),
        ("wrap8", "13G zt C-u", [(8, 9, 5, 6), (8, 9, 5, 6), (7, 9, 6, 6), (1, 1, 1, 1)]),
        ("wrap8", "13G zt C-b", [(5, 8, 4, 1), (4, 8, 5, 1), (3, 8, 6, 1), (1, 29, 32, 1)]),
        ("wrap8", "13G zt C-d", [(15, 18, 4, 1), (15, 18, 4, 1), (16, 19, 4, 1), (16, 30, 15, 1)]),
        ("wrap8", "13G zt C-f", [(18, 21, 4, 1), (19, 22, 4, 1), (20, 23, 4, 1), (43, 46, 4, 1)]),
        ("wrap8", "13G zt C-u C-u", [(3, 7, 5, 6), (3, 7, 5, 6), (1, 6, 6, 6), (1, 1, 1, 1)]),
        ("wrapmix", "C-d", [(6, 9, 4, 1), (6, 9, 4, 1), (7, 10, 4, 1), (15, 18, 4, 1)]),
        ("wrapmix", "C-d C-d", [(11, 13, 6, 7), (11, 13, 6, 7), (12, 13, 5, 7), (21, 30, 11, 81)]),
        ("wrapmix", "C-d C-d C-d", [(13, 16, 4, 7), (13, 16, 4, 7), (15, 19, 5, 7), (21, 46, 28, 1)]),
        ("wrapmix", "C-d C-d C-d C-d", [(18, 20, 4, 160), (18, 21, 8, 7), (20, 21, 6, 7), (21, 50, 35, 1)]),
        ("wrapmix", "C-d C-d C-d C-d C-d C-d", [(21, 26, 6, 7), (26, 29, 4, 7), (28, 31, 6, 7), (21, 50, 35, 1)]),
        ("wrapmix", "C-f", [(9, 12, 4, 1), (10, 13, 7, 1), (11, 13, 6, 1), (27, 30, 4, 1)]),
        ("wrapmix", "C-f C-f", [(14, 16, 3, 1), (16, 19, 4, 1), (18, 21, 8, 1), (50, 50, 1, 1)]),
        ("wrapmix", "C-f C-f C-f", [(20, 21, 6, 1), (21, 24, 4, 1), (24, 27, 4, 1), (50, 50, 1, 1)]),
        ("wrapmix", "C-f C-f C-f C-f C-f", [(30, 31, 4, 1), (37, 40, 4, 1), (42, 45, 4, 1), (50, 50, 1, 1)]),
        ("wrapmix", "G C-u", [(39, 42, 4, 7), (38, 42, 5, 7), (36, 42, 7, 7), (11, 33, 32, 1)]),
        ("wrapmix", "G C-u C-u", [(34, 37, 4, 7), (33, 37, 5, 7), (31, 37, 7, 7), (1, 20, 25, 161)]),
        ("wrapmix", "G C-u C-u C-u C-u", [(28, 31, 6, 7), (25, 29, 5, 7), (21, 27, 7, 7), (1, 1, 1, 1)]),
        ("wrapmix", "G C-b", [(36, 42, 7, 1), (34, 41, 8, 1), (32, 40, 9, 1), (1, 25, 32, 1)]),
        ("wrapmix", "G C-b C-b", [(30, 34, 7, 1), (27, 32, 8, 1), (24, 30, 7, 1), (1, 25, 32, 1)]),
        ("wrapmix", "G C-b C-b C-b", [(22, 26, 5, 1), (21, 26, 6, 1), (18, 22, 9, 1), (1, 25, 32, 1)]),
        ("wrapmix", "25G H", [(21, 24, 4, 1), (21, 24, 4, 1), (21, 24, 4, 1), (1, 1, 1, 1)]),
        ("wrapmix", "25G L", [(21, 26, 6, 1), (21, 26, 6, 1), (21, 29, 9, 1), (1, 25, 32, 1)]),
        ("wrapmix", "25G M", [(21, 25, 5, 1), (21, 25, 5, 1), (21, 26, 6, 1), (1, 15, 18, 1)]),
        ("wrapmix", "G H", [(44, 47, 7, 1), (43, 46, 4, 1), (42, 45, 4, 1), (21, 24, 4, 1)]),
        ("wrapmix", "G L", [(44, 50, 10, 1), (43, 50, 11, 1), (42, 50, 12, 1), (21, 50, 35, 1)]),
        ("wrapmix", "G M", [(44, 47, 7, 1), (43, 46, 4, 1), (42, 46, 5, 1), (21, 36, 18, 1)]),
        ("wrapmix", "G 3L", [(44, 48, 8, 1), (43, 48, 9, 1), (42, 48, 10, 1), (21, 48, 33, 1)]),
        ("wrapmix", "15G 3H", [(12, 14, 6, 1), (11, 13, 6, 1), (10, 13, 7, 1), (1, 3, 3, 1)]),
        ("wrapmix", "15G L", [(12, 15, 7, 1), (11, 15, 8, 1), (10, 15, 9, 1), (1, 25, 32, 1)]),
        ("wrapmix", "25G zt C-u", [(21, 24, 4, 1), (21, 24, 4, 1), (20, 21, 6, 7), (12, 13, 5, 7)]),
        ("wrapmix", "25G zt C-d", [(27, 30, 4, 1), (27, 30, 4, 1), (28, 31, 6, 7), (22, 40, 21, 1)]),
        ("wrapmix", "25G zt C-b", [(18, 20, 3, 1), (17, 20, 4, 1), (16, 20, 5, 1), (1, 25, 32, 1)]),
        ("wrapmix", "25G zt C-f", [(30, 31, 4, 1), (30, 31, 4, 1), (30, 31, 4, 1), (50, 50, 1, 1)]),
    ] {
        let text = if file == "wrap8" { &wrap8 } else { &wrapmix };
        for reveal in ["insert", "cursor"] {
            for (height, want) in [10, 11, 12, 35].into_iter().zip(want) {
                let got = page_run(text, 84, height, keys, |app| {
                    app.config.layout.measure = 80;
                    app.config.layout.reveal = reveal.into();
                });
                if got != want {
                    differences.push((file, reveal, keys, height, got, want));
                }
            }
        }
    }
    assert!(differences.is_empty(), "(file, reveal, keys, height, got, want)\n{}",
        differences.iter().map(|d| format!("{d:?}")).collect::<Vec<_>>().join("\n"));
}

/// Every kind of row, both reveal settings: `Ctrl-d` and `Ctrl-f` reach the
/// last line and `Ctrl-u` and `Ctrl-b` the first, each key leaving the
/// cursor in a view the next frame keeps; `H` `M` `L` move only the cursor.
#[test]
fn page_keys_through_every_kind_of_row() {
    let ctrl = |app: &mut App, c: char| {
        app.absorb(CtEvent::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)));
        app.sync_after_input();
    };
    let mut problems = vec![];
    for reveal in ["insert", "cursor"] {
        for (name, mut app) in cases(reveal) {
            draw(&mut app);
            feed(&mut app, "gg");
            draw(&mut app);
            for key in ['d', 'u', 'f', 'b'] {
                let mut steps = 0;
                loop {
                    let before = (rows(&app), app.buffer.cursor);
                    ctrl(&mut app, key);
                    draw(&mut app);
                    let (top, row) = rows(&app);
                    let (height, _) = window(&app);
                    if row < top || row >= top + height {
                        problems.push(format!("{reveal} {name} C-{key}: cursor row {row} outside {top}+{height}"));
                    }
                    draw(&mut app);
                    if rows(&app).0 != top {
                        problems.push(format!("{reveal} {name} C-{key}: redraw moved {top} to {}", rows(&app).0));
                    }
                    steps += 1;
                    if (rows(&app), app.buffer.cursor) == before || steps > 300 {
                        break;
                    }
                }
                // Down ends on the last row of text, up with the first row
                // on top (`Ctrl-b` leaves the cursor at the bottom).
                let (top, row) = rows(&app);
                let end = app.cache.borrow().line_rows(app.buffer.last_line()).1;
                let done = match key {
                    'd' | 'f' => row >= end || app.buffer.cursor.line == app.buffer.last_line(),
                    'u' => top == 0 && row <= app.cache.borrow().line_rows(0).1,
                    _ => top == 0,
                };
                if !done {
                    problems.push(format!("{reveal} {name} C-{key}: stopped at {top}, {row} (end {end}) after {steps}"));
                }
            }
            feed(&mut app, "gg");
            draw(&mut app);
            for _ in 0..3 {
                ctrl(&mut app, 'd');
                draw(&mut app);
            }
            for keys in ["H", "M", "L", "3H", "2L"] {
                let top = rows(&app).0;
                feed(&mut app, keys);
                draw(&mut app);
                let (after, row) = rows(&app);
                let (height, _) = window(&app);
                if row < after || row >= after + height {
                    problems.push(format!("{reveal} {name} {keys}: cursor row {row} outside {after}+{height}"));
                }
                if after != top && name != "a fold" {
                    problems.push(format!("{reveal} {name} {keys}: view moved {top} to {after}"));
                }
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn shrinking_buffer_places_view_like_neovim() {
    // Neovim 0.11.5, scrolloff=3. One-based (top, cursor) at 10, 12
    // and 35 text rows. The initial insertion is itself undoable.
    let text = "line\n".repeat(80);
    for (keys, expected) in [
        ("30G u u G j", [(1, 1); 3]),
        ("30G u C-r G", [(71, 80), (69, 80), (46, 80)]),
        ("30G dG", [(26, 29), (25, 29), (1, 29)]),
        ("30G dG u G C-r", [(20, 29), (18, 29), (1, 29)]),
        ("30G ggdG", [(1, 1); 3]),
        ("30G ggdG u G C-r", [(1, 1); 3]),
        ("30G :%d\r", [(1, 1); 3]),
        ("yy 30G GVggp", [(1, 1); 3]),
        ("30G 2GdG", [(1, 1); 3]),
        ("30G 2GdG u G C-r", [(1, 1); 3]),
        ("2GdG yy 79p G u", [(1, 1); 3]),
    ] {
        for (height, want) in [10, 12, 35].into_iter().zip(expected) {
            for reveal in ["insert", "cursor"] {
                let mut app = app_sized(&text, W, height + 5);
                app.config.layout.reveal = reveal.into();
                draw(&mut app);
                for step in keys.split(' ') {
                    page_step(&mut app, height, step);
                    draw(&mut app);
                    let (top, row) = rows(&app);
                    assert!(top <= app.buffer.last_line() && (top..top + window(&app).0).contains(&row),
                        "{keys:?} after {step:?}, {height}, {reveal}: {top}, {row}");
                }
                assert_eq!((app.scroll_hint() + 1, app.buffer.cursor.line + 1), want,
                    "{keys:?}, {height}, {reveal}");
            }
        }
    }
}

#[test]
fn shrinking_folded_buffer_updates_both_panes() {
    let text = format!("# One\nbody\n# Two\n{}", "line\n".repeat(77));
    for reveal in ["insert", "cursor"] {
        let mut app = app_sized(&text, W, H);
        app.config.layout.reveal = reveal.into();
        feed(&mut app, "za30G");
        draw(&mut app);
        assert!(!app.folds().is_empty());
        let other = app.focus_pane;
        app.split_pane(true);
        draw(&mut app);
        assert!(app.layout.pane(other).unwrap().scroll.get() > 0);
        feed(&mut app, ":%d\r");
        draw(&mut app);
        assert_eq!(rows(&app), (0, 0));
        assert_eq!(app.layout.pane(other).unwrap().scroll.get(), 0);
    }
}

/// Neovim 0.11.5, 80 columns, scrolloff=3, 10/12/35 text rows.
/// Check the screen row too, to distinguish a clipped wrap from a whole one.
#[test]
fn line_scroll_and_placement_as_neovim() {
    let plain = fifty();
    let eight = plain.replace("line 8\n", &("x".repeat(300) + "\n"));
    let last = plain.replace("line 50", &"x".repeat(300));
    let tall = plain.replace("line 8", &"x".repeat(3000));
    let tail = plain.replace("line 50", &"x".repeat(3000));
    let sixteen = plain.replace("line 16", &"x".repeat(390));
    let mix = plain.replace("line 12", &"x".repeat(300)).replace("line 20 hit", &"x".repeat(390))
        .replace("line 30", &"x".repeat(200)).replace("line 46", &"x".repeat(300));
    let pair = plain.replace("line 18", &"x".repeat(300)).replace("line 19", &"x".repeat(300));
    let final8 = plain.replace("line 50", &"x".repeat(620));
    let huge = plain.replace("line 12", &"x".repeat(3000));
    let wrapped = |wraps: &[(usize, usize)]| -> String {
        (1..=50).map(|i| match wraps.iter().find(|&&(line, _)| line == i) {
            Some(&(_, len)) => "x".repeat(len) + "\n",
            None => format!("line {i}\n"),
        }).collect()
    };
    let gap = wrapped(&[(15, 460), (21, 540)]);
    let a = wrapped(&[(8, 300), (15, 460), (21, 540), (32, 3000)]);
    let b = wrapped(&[(8, 540), (15, 300), (21, 460), (32, 3000)]);
    let mut differences = vec![];
    for (text, keys, expected) in [
        (&gap, "20G zb", [(19, 20, 2, 1), (16, 20, 5, 1), (1, 20, 25, 1)]),
        (&huge, "12G 560l", [(12, 12, 7, 561), (12, 12, 8, 561), (12, 12, 8, 561)]),
        (&a, "32G 80l", [(32, 32, 2, 81), (32, 32, 2, 81), (32, 32, 2, 81)]),
        (&a, "32G 480l", [(32, 32, 7, 481), (32, 32, 7, 481), (32, 32, 7, 481)]),
        (&a, "32G 560l", [(32, 32, 7, 561), (32, 32, 8, 561), (32, 32, 8, 561)]),
        (&a, "32G 720l", [(32, 32, 7, 721), (32, 32, 9, 721), (32, 32, 10, 721)]),
        (&a, "32G 2560l", [(32, 32, 7, 2561), (32, 32, 9, 2561), (32, 32, 32, 2561)]),
        (&a, "20G", [(19, 20, 2, 1), (18, 20, 3, 1), (1, 20, 28, 1)]),
        (&a, "20G C-e", [(20, 21, 2, 1), (19, 21, 3, 1), (2, 20, 27, 1)]),
        (&a, "21G", [(20, 21, 2, 1), (19, 21, 3, 1), (4, 21, 26, 1)]),
        (&a, "8G", [(5, 8, 4, 1), (3, 8, 6, 1), (1, 8, 8, 1)]),
        (&a, "G", [(41, 50, 10, 1), (39, 50, 12, 1), (33, 50, 18, 1)]),
        (&a, "G gg", [(1, 1, 1, 1), (1, 1, 1, 1), (1, 1, 1, 1)]),
        (&a, "G 3k", [(41, 47, 7, 1), (39, 47, 9, 1), (33, 47, 15, 1)]),
        (&a, "G C-e C-y", [(41, 50, 10, 1), (39, 50, 12, 1), (33, 50, 18, 1)]),
        (&a, "G 33G", [(33, 33, 1, 1), (33, 33, 1, 1), (33, 33, 1, 1)]),
        (&a, "32G j", [(33, 33, 1, 1), (33, 33, 1, 1), (33, 33, 1, 1)]),
        (&a, "33G k", [(32, 32, 1, 1), (32, 32, 1, 1), (32, 32, 1, 1)]),
        (&a, "31G j", [(32, 32, 1, 1), (32, 32, 1, 1), (32, 32, 1, 1)]),
        (&a, "7G j", [(5, 8, 4, 1), (3, 8, 6, 1), (1, 8, 8, 1)]),
        (&a, "9G k", [(5, 8, 4, 1), (4, 8, 5, 1), (1, 8, 8, 1)]),
        (&a, "14G j", [(13, 15, 3, 1), (12, 15, 4, 1), (1, 15, 18, 1)]),
        (&a, "16G k", [(13, 15, 3, 1), (12, 15, 4, 1), (1, 15, 18, 1)]),
        (&a, "21G j", [(20, 22, 9, 1), (19, 22, 10, 1), (5, 22, 32, 1)]),
        (&a, "22G k", [(20, 21, 2, 1), (19, 21, 3, 1), (5, 21, 25, 1)]),
        (&a, "8G 160l", [(5, 8, 6, 161), (3, 8, 8, 161), (1, 8, 10, 161)]),
        (&a, "15G 240l", [(13, 15, 6, 241), (12, 15, 7, 241), (1, 15, 21, 241)]),
        (&a, "21G 240l", [(20, 21, 5, 241), (19, 21, 6, 241), (4, 21, 29, 241)]),
        (&a, "4l 5 C-e", [(6, 9, 7, 5), (6, 9, 7, 5), (6, 9, 7, 5)]),
        (&a, "8 C-e C-y", [(8, 11, 7, 1), (8, 11, 7, 1), (8, 12, 8, 1)]),
        (&a, "20G C-e C-y", [(19, 20, 2, 1), (18, 20, 3, 1), (1, 20, 28, 1)]),
        (&a, "8G zt", [(5, 8, 4, 1), (5, 8, 4, 1), (5, 8, 4, 1)]),
        (&a, "8G zz", [(5, 8, 4, 1), (4, 8, 5, 1), (1, 8, 8, 1)]),
        (&a, "8G zb", [(5, 8, 4, 1), (3, 8, 6, 1), (1, 8, 8, 1)]),
        (&a, "15G zt", [(13, 15, 3, 1), (12, 15, 4, 1), (12, 15, 4, 1)]),
        (&a, "15G zz", [(13, 15, 3, 1), (12, 15, 4, 1), (5, 15, 14, 1)]),
        (&a, "15G zb", [(13, 15, 3, 1), (12, 15, 4, 1), (1, 15, 18, 1)]),
        (&a, "20G zt", [(19, 20, 2, 1), (18, 20, 3, 1), (17, 20, 4, 1)]),
        (&a, "20G zz", [(19, 20, 2, 1), (18, 20, 3, 1), (9, 20, 17, 1)]),
        (&a, "20G zb", [(19, 20, 2, 1), (16, 20, 5, 1), (1, 20, 28, 1)]),
        (&a, "21G zt", [(20, 21, 2, 1), (19, 21, 3, 1), (18, 21, 4, 1)]),
        (&a, "21G zz", [(20, 21, 2, 1), (19, 21, 3, 1), (11, 21, 16, 1)]),
        (&a, "21G zb", [(20, 21, 2, 1), (18, 21, 4, 1), (4, 21, 26, 1)]),
        (&a, "31G zt", [(31, 31, 1, 1), (31, 31, 1, 1), (31, 31, 1, 1)]),
        (&a, "31G zz", [(31, 31, 1, 1), (31, 31, 1, 1), (31, 31, 1, 1)]),
        (&a, "31G zb", [(22, 31, 10, 1), (22, 31, 10, 1), (9, 31, 34, 1)]),
        (&a, "33G zt", [(33, 33, 1, 1), (33, 33, 1, 1), (33, 33, 1, 1)]),
        (&a, "33G zz", [(33, 33, 1, 1), (33, 33, 1, 1), (33, 33, 1, 1)]),
        (&a, "33G zb", [(33, 33, 1, 1), (33, 33, 1, 1), (33, 33, 1, 1)]),
        (&b, "20G", [(18, 20, 3, 1), (17, 20, 4, 1), (1, 20, 29, 1)]),
        (&b, "20G C-e", [(19, 21, 3, 1), (18, 21, 4, 1), (2, 20, 28, 1)]),
        (&b, "21G", [(19, 21, 3, 1), (18, 21, 4, 1), (4, 21, 27, 1)]),
        (&b, "8G", [(7, 8, 2, 1), (5, 8, 4, 1), (1, 8, 8, 1)]),
        (&b, "G", [(41, 50, 10, 1), (39, 50, 12, 1), (33, 50, 18, 1)]),
        (&b, "G gg", [(1, 1, 1, 1), (1, 1, 1, 1), (1, 1, 1, 1)]),
        (&b, "G 3k", [(41, 47, 7, 1), (39, 47, 9, 1), (33, 47, 15, 1)]),
        (&b, "G C-e C-y", [(41, 50, 10, 1), (39, 50, 12, 1), (33, 50, 18, 1)]),
        (&b, "G 33G", [(33, 33, 1, 1), (33, 33, 1, 1), (33, 33, 1, 1)]),
        (&b, "32G j", [(33, 33, 1, 1), (33, 33, 1, 1), (33, 33, 1, 1)]),
        (&b, "33G k", [(32, 32, 1, 1), (32, 32, 1, 1), (32, 32, 1, 1)]),
        (&b, "31G j", [(32, 32, 1, 1), (32, 32, 1, 1), (32, 32, 1, 1)]),
        (&b, "7G j", [(7, 8, 2, 1), (5, 8, 4, 1), (1, 8, 8, 1)]),
        (&b, "9G k", [(7, 8, 2, 1), (6, 8, 3, 1), (1, 8, 8, 1)]),
        (&b, "14G j", [(12, 15, 4, 1), (10, 15, 6, 1), (1, 15, 21, 1)]),
        (&b, "16G k", [(12, 15, 4, 1), (12, 15, 4, 1), (1, 15, 21, 1)]),
        (&b, "21G j", [(20, 22, 8, 1), (19, 22, 9, 1), (5, 22, 32, 1)]),
        (&b, "22G k", [(19, 21, 3, 1), (18, 21, 4, 1), (5, 21, 26, 1)]),
        (&b, "8G 160l", [(7, 8, 4, 161), (5, 8, 6, 161), (1, 8, 10, 161)]),
        (&b, "15G 240l", [(12, 15, 7, 241), (11, 15, 8, 241), (1, 15, 24, 241)]),
        (&b, "21G 240l", [(19, 21, 6, 241), (18, 21, 7, 241), (4, 21, 30, 241)]),
        (&b, "4l 5 C-e", [(6, 7, 2, 5), (6, 8, 3, 5), (6, 9, 10, 5)]),
        (&b, "8 C-e C-y", [(8, 9, 8, 1), (8, 10, 9, 1), (8, 12, 11, 1)]),
        (&b, "20G C-e C-y", [(18, 20, 3, 1), (17, 20, 4, 1), (1, 20, 29, 1)]),
        (&b, "8G zt", [(7, 8, 2, 1), (6, 8, 3, 1), (5, 8, 4, 1)]),
        (&b, "8G zz", [(7, 8, 2, 1), (6, 8, 3, 1), (1, 8, 8, 1)]),
        (&b, "8G zb", [(7, 8, 2, 1), (5, 8, 4, 1), (1, 8, 8, 1)]),
        (&b, "15G zt", [(12, 15, 4, 1), (12, 15, 4, 1), (12, 15, 4, 1)]),
        (&b, "15G zz", [(12, 15, 4, 1), (11, 15, 5, 1), (5, 15, 17, 1)]),
        (&b, "15G zb", [(12, 15, 4, 1), (10, 15, 6, 1), (1, 15, 21, 1)]),
        (&b, "20G zt", [(18, 20, 3, 1), (17, 20, 4, 1), (17, 20, 4, 1)]),
        (&b, "20G zz", [(18, 20, 3, 1), (17, 20, 4, 1), (9, 20, 15, 1)]),
        (&b, "20G zb", [(17, 20, 4, 1), (16, 20, 5, 1), (1, 20, 29, 1)]),
        (&b, "21G zt", [(19, 21, 3, 1), (18, 21, 4, 1), (18, 21, 4, 1)]),
        (&b, "21G zz", [(19, 21, 3, 1), (18, 21, 4, 1), (11, 21, 14, 1)]),
        (&b, "21G zb", [(19, 21, 3, 1), (18, 21, 4, 1), (4, 21, 27, 1)]),
        (&b, "31G zt", [(31, 31, 1, 1), (31, 31, 1, 1), (31, 31, 1, 1)]),
        (&b, "31G zz", [(31, 31, 1, 1), (31, 31, 1, 1), (31, 31, 1, 1)]),
        (&b, "31G zb", [(22, 31, 10, 1), (22, 31, 10, 1), (9, 31, 31, 1)]),
        (&b, "33G zt", [(33, 33, 1, 1), (33, 33, 1, 1), (33, 33, 1, 1)]),
        (&b, "33G zz", [(33, 33, 1, 1), (33, 33, 1, 1), (33, 33, 1, 1)]),
        (&b, "33G zb", [(33, 33, 1, 1), (33, 33, 1, 1), (33, 33, 1, 1)]),
        (&pair, "23G zt 19G", [(18,19,5,1); 3]),
        (&pair, "20G zz", [(19,20,5,1), (18,20,9,1), (6,20,21,1)]),
        (&pair, "20G zb", [(18,20,9,1), (17,20,10,1), (1,20,26,1)]),
        (&pair, "17G zb", [(12,17,6,1), (10,17,8,1), (1,17,17,1)]),
        (&pair, "20G", [(19,20,5,1), (17,20,10,1), (1,20,26,1)]),
        (&pair, "16G zt 20G", [(18,20,9,1), (17,20,10,1), (13,20,14,1)]),
        (&pair, "16G zt 2 C-e", [(16,18,3,1), (16,18,3,1), (15,18,4,1)]),
        (&final8, "49G", [(46,49,4,1), (46,49,4,1), (23,49,27,1)]),
        (&final8, "49G zb zz", [(48,49,2,1), (47,49,3,1), (36,49,14,1)]),
        (&final8, "49G zt", [(46,49,4,1); 3]),
        (&final8, "49G zb", [(48,49,2,1), (46,49,4,1), (23,49,27,1)]),
        (&final8, "49G zz", [(46,49,4,1), (47,49,3,1), (36,49,14,1)]),
        (&huge, "20G", [(16,20,5,1), (14,20,7,1), (13,20,8,1)]),
        (&huge, "13G zz", [(13,13,1,1); 3]),
        (&huge, "13G zb", [(13,13,1,1); 3]),
        (&plain, "G C-e", [(42,50,9,1), (40,50,11,1), (17,50,34,1)]),
        (&last, "G C-e", [(45,50,6,1), (43,50,8,1), (20,50,31,1)]),
        (&last, "G 40 C-e", [(50,50,1,1); 3]),
        (&eight, "4l 5 C-e", [(6,9,7,5); 3]),
        (&eight, "4l 8 C-e C-y", [(8,11,7,5), (8,12,8,5), (8,12,8,5)]),
        (&mix, "G 8 C-e", [(50,50,1,1), (50,50,1,1), (29,50,27,1)]),
        (&plain, "3 C-d resize:+2", [(3,7,5,1), (3,7,5,1), (4,7,4,1)]),
        (&eight, "3 C-d resize:+2", [(3,7,5,1), (3,7,5,1), (4,7,4,1)]),
        (&plain, "3 C-d resize:-2", [(4,7,4,1); 3]),
        (&eight, "3 C-d resize:-2", [(5,7,3,1), (4,7,4,1), (4,7,4,1)]),
        (&sixteen, "20G", [(17,20,4,1), (16,20,9,1), (1,20,24,1)]),
        (&mix, "20G", [(18,20,3,1), (16,20,5,1), (1,20,23,1)]),
        (&tall, "4l 5 C-e", [(6,6,1,5); 3]),
        (&tall, "4l 8 C-e", [(9,12,4,5); 3]),
        (&tall, "4l 8 C-e C-y", [(8,8,1,5); 3]),
        (&tall, "8G C-e", [(9,12,4,1); 3]),
        (&tall, "9G zt", [(9,9,1,1); 3]),
        (&tail, "G C-e", [(50,50,1,1); 3]),
        (&tail, "G 40 C-e", [(50,50,1,1); 3]),
        (&tail, "G 4l C-y", [(49,49,1,5); 3]),
        (&eight, "9G zt", [(8,9,5,1); 3]),
    ] {
        for reveal in ["insert", "cursor"] {
            for (height, want) in [10, 12, 35].into_iter().zip(expected) {
                let got = page_run(text, 84, height, keys, |app| {
                    app.config.layout.measure = 80;
                    app.config.layout.reveal = reveal.into();
                });
                if got != want {
                    differences.push(format!("{keys} {height} {reveal}: {got:?} expected {want:?}"));
                }
            }
        }
    }
    assert!(differences.is_empty(), "{}", differences.join("\n"));
}

#[test]
fn split_and_only_after_half_page_as_neovim() {
    // Without pane padding the two editors give the new split the same height.
    for reveal in ["insert", "cursor"] {
        for (height, plain, wrapped) in [(10, (5,3), (7,4)), (12, (5,3), (6,4)), (35, (4,1), (4,1))] {
            for (text, (split, only)) in [(fifty(), plain), (fifty().replace("line 8", &"x".repeat(300)), wrapped)] {
                let mut app = app_sized(&text, 84, height + 1);
                app.config.layout.padding_top = 0;
                app.config.layout.padding_bottom = 0;
                app.config.layout.measure = 80;
                app.config.layout.reveal = reveal.into();
                draw(&mut app);
                for step in ["3", "C-d", ":sp\r"] {
                    page_step(&mut app, height, step);
                    draw(&mut app);
                }
                assert_eq!(window(&app).0, usize::from(height / 2));
                assert_eq!(rows(&app), (split - 1, 6), "split {height} {reveal}");
                feed(&mut app, ":only\r");
                draw(&mut app);
                assert_eq!(rows(&app), (only - 1, 6), "only {height} {reveal}");
            }
        }
    }
}
