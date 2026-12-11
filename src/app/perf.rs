//! Timing on a large document: what one keystroke costs at 100,000 lines.
//!
//! Every edit used to walk the whole document several times (the render
//! cache re-verified every line, the block cache rescanned to the end when
//! the line count moved, the word count re-read the rope), so a typed
//! character cost ~50 ms at 4.5 MB. The work is now proportional to the
//! edit, and this holds it there.
//!
//! Timings mean little in a debug build, so it is `#[ignore]`d:
//!
//! ```sh
//! cargo test --release -- --ignored perf_large_doc --nocapture
//! ```

use super::*;
use crate::test_support::app_with_clean_history as app_with;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;

/// One keystroke and the frame after it, as the event loop runs them: the
/// key, then the caches, then the draw (which syncs the render cache and
/// draws the status line, word count included).
fn keystroke(app: &mut App, term: &mut Terminal<TestBackend>, code: KeyCode) -> Duration {
    let t = Instant::now();
    app.on_key(KeyEvent::new(code, KeyModifiers::NONE));
    app.sync_after_input();
    app.refresh_blocks();
    app.refresh_focus();
    term.draw(|f| crate::render::frame::render(f, app)).unwrap();
    t.elapsed()
}

/// The slowest of a few runs would be noise-bound; the median of several is
/// what a user feels while typing.
fn median(mut v: Vec<Duration>) -> Duration {
    v.sort();
    v[v.len() / 2]
}

#[test]
#[ignore]
fn perf_large_doc() {
    let doc: String = (0..100_000)
        .map(|i| format!("Line {i} with *some* text and a [link](x) #tag\n"))
        .collect();
    let mut app = app_with(&doc);
    app.term_size = (100, 40);
    let mut term = Terminal::new(TestBackend::new(100, 40)).unwrap();
    app.refresh_blocks();
    term.draw(|f| crate::render::frame::render(f, &app)).unwrap();

    // Halfway down, so neither end of the document is the cheap side.
    for _ in 0..50_000 {
        app.on_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
    }
    app.sync_after_input();
    keystroke(&mut app, &mut term, KeyCode::Char('i'));

    let typed = median((0..21).map(|_| keystroke(&mut app, &mut term, KeyCode::Char('x'))).collect());
    let enter = median((0..9).map(|_| keystroke(&mut app, &mut term, KeyCode::Enter)).collect());
    keystroke(&mut app, &mut term, KeyCode::Esc);
    let dd = median(
        (0..9)
            .map(|_| {
                keystroke(&mut app, &mut term, KeyCode::Char('d'));
                keystroke(&mut app, &mut term, KeyCode::Char('d'))
            })
            .collect(),
    );
    let u = median((0..9).map(|_| keystroke(&mut app, &mut term, KeyCode::Char('u'))).collect());
    let j = median((0..9).map(|_| keystroke(&mut app, &mut term, KeyCode::Char('j'))).collect());
    // The first line: a note's title, and the head of the file, which the
    // block cache used to rebuild from scratch on every edit.
    keystroke(&mut app, &mut term, KeyCode::Char('g'));
    keystroke(&mut app, &mut term, KeyCode::Char('g'));
    keystroke(&mut app, &mut term, KeyCode::Char('i'));
    let title = median((0..21).map(|_| keystroke(&mut app, &mut term, KeyCode::Char('x'))).collect());
    eprintln!(
        "100,000 lines: typed char {typed:?}, Enter {enter:?}, dd {dd:?}, u {u:?}, j {j:?}, typed on line 0 {title:?}"
    );

    // A debug build is ~20x slower throughout, so `cargo test -- --ignored`
    // without `--release` reports the numbers without holding them to it.
    if cfg!(debug_assertions) {
        return;
    }
    // The target is 5 ms a keystroke; the margin covers a slow or busy machine.
    let limit = Duration::from_millis(10);
    for (what, took) in [("typed char", typed), ("Enter", enter), ("dd", dd), ("u", u), ("j", j), ("typed on line 0", title)] {
        assert!(took < limit, "{what} took {took:?} at 100,000 lines");
    }
}

/// `j` in prose above hundreds of Mermaid fences: each move changes the
/// active line, so the row index is rebuilt, and that must not read every
/// fence body again. The fences are never on screen, and the renderer is
/// a path with nothing there, so no diagram is drawn: what is timed is the
/// row index's walk over them, against the same document with no renderer.
#[test]
#[ignore]
fn perf_mermaid_fences() {
    let fence = format!("```mermaid\nflowchart TD\n{}```\n\n", "  Alpha --> Beta[\"a longer label\"]\n".repeat(40));
    let doc = format!("{}{}", "prose line\n".repeat(200), fence.repeat(500));
    let time = |renderer: Option<&str>| {
        // The cursor's line raw: each move changes the active set.
        let mut config = crate::test_support::legacy_config();
        config.layout.conceal = true;
        config.markdown.mermaid_renderer = renderer.map(Into::into);
        let mut app = crate::test_support::app_with_config(&doc, config);
        app.term_size = (100, 40);
        let mut term = Terminal::new(TestBackend::new(100, 40)).unwrap();
        app.refresh_blocks();
        term.draw(|f| crate::render::frame::render(f, &app)).unwrap();
        let indexes = app.cache.borrow().indexes();
        let moved = median((0..41).map(|_| keystroke(&mut app, &mut term, KeyCode::Char('j'))).collect());
        assert!(app.cache.borrow().indexes() >= indexes + 41, "each move rebuilt the row index");
        moved
    };
    let without = time(None);
    let with = time(Some("/nonexistent/shoin-perf-merman"));
    eprintln!("perf_mermaid_fences: j over 500 offscreen fences, median {with:?}; no renderer {without:?}");
    if !cfg!(debug_assertions) {
        assert!(with < without * 2 + Duration::from_micros(200), "j cost {with:?} against {without:?}");
    }
}

/// A very long wrapped paragraph whose last rows are at the top of the
/// pane, with the cursor in the prose under it and no Mermaid: each frame
/// keeps the view's top where it was in the text, and that must cost what
/// the rows on screen cost, not what the paragraph's length does. A redraw
/// and a `j` `k` there are timed.
///
/// ```sh
/// cargo test --release -- --ignored perf_long_wrapped_top --nocapture
/// ```
#[test]
#[ignore]
fn perf_long_wrapped_top() {
    let para = "Some *emphasis* and a [link](x) in a very long paragraph. ".repeat(20_000);
    let doc = format!("{para}\n{}", "prose line\n".repeat(20));
    let mut config = crate::config::Config::default();
    config.layout.conceal = true;
    let mut app = crate::test_support::app_with_config(&doc, config);
    app.term_size = (100, 40);
    let mut term = Terminal::new(TestBackend::new(100, 40)).unwrap();
    app.refresh_blocks();
    term.draw(|f| crate::render::frame::render(f, &app)).unwrap();
    keystroke(&mut app, &mut term, KeyCode::Char('G'));
    let top = |app: &App| app.focused_pane().unwrap().scroll.get();
    let line = |app: &App| app.cache.borrow().row(top(app)).unwrap().line();
    assert_eq!(line(&app), 0, "the paragraph's last rows are on top");
    assert!(top(&app) > 1000, "far into it");
    let redraw = median(
        (0..41)
            .map(|_| {
                let t = Instant::now();
                term.draw(|f| crate::render::frame::render(f, &app)).unwrap();
                t.elapsed()
            })
            .collect(),
    );
    let moved = median(
        (0..41)
            .map(|i| keystroke(&mut app, &mut term, KeyCode::Char(if i % 2 == 0 { 'k' } else { 'j' })))
            .collect(),
    );
    assert_eq!(line(&app), 0, "and stay there");
    eprintln!("perf_long_wrapped_top: redraw median {redraw:?}, j/k median {moved:?}");
    let pattern = crate::text::pattern::Pattern::compile("emphasis", false, None).unwrap();
    app.search = Some(crate::app::Search::new("emphasis".into(), false, pattern));
    term.draw(|f| crate::render::frame::render(f, &app)).unwrap();
    let searching = median(
        (0..41)
            .map(|_| {
                let t = Instant::now();
                term.draw(|f| crate::render::frame::render(f, &app)).unwrap();
                t.elapsed()
            })
            .collect(),
    );
    eprintln!("perf_long_wrapped_top: search redraw median {searching:?}");
}

/// A TeX file against a `.txt` of the same text: the TeX highlighter's
/// scan, at open and per edit, on a 5,000-line document and on one 200 KB
/// paragraph line. Prints the numbers, and holds a TeX keystroke to at most
/// twice the `.txt` one.
///
/// ```sh
/// cargo test --release -- --ignored perf_tex --nocapture
/// ```
#[test]
#[ignore]
fn perf_tex_against_txt() {
    use crate::text::buffer::Syntax;
    let unit = "Some \\emph{text} with $x^2 + \\alpha$ and a {brace} % comment\n";
    let lines: String = (0..5_000)
        .map(|i| match i % 50 {
            10 => "\\begin{align*}\n".to_string(),
            12 => "\\end{align*}\n".to_string(),
            20 => "\\begin{verbatim}\n".to_string(),
            25 => "\\end{verbatim}\n".to_string(),
            30 => format!("\\section{{Part {i}}}\n"),
            _ => unit.to_string(),
        })
        .collect();
    let long = format!("first\n{}\nlast\n", unit.trim_end().repeat(200_000 / unit.len()));
    for (name, doc) in [("5,000 lines", &lines), ("one 200 KB line", &long)] {
        let mut report = Vec::new();
        let mut typed_txt = None;
        for syntax in [Syntax::PlainProse, Syntax::Tex] {
            let mut app = app_with(doc);
            app.buffer.syntax = syntax;
            app.term_size = (100, 40);
            let mut term = Terminal::new(TestBackend::new(100, 40)).unwrap();
            // Open: classify every line and draw the first frame.
            let t = Instant::now();
            app.refresh_blocks();
            term.draw(|f| crate::render::frame::render(f, &app)).unwrap();
            let open = t.elapsed();
            // A full redraw: every line's entry built again, as after a
            // theme change.
            let redraw = median(
                (0..5)
                    .map(|_| {
                        *app.cache.borrow_mut() = crate::render::cache::RenderCache::default();
                        let t = Instant::now();
                        term.draw(|f| crate::render::frame::render(f, &app)).unwrap();
                        t.elapsed()
                    })
                    .collect(),
            );
            // A typed character in the middle (on the long line, in it).
            let mid = if name == "5,000 lines" { 2_501 } else { 1 };
            app.buffer.cursor = crate::text::cursor::Cursor::new(mid, 3);
            keystroke(&mut app, &mut term, KeyCode::Char('i'));
            let typed = median((0..21).map(|_| keystroke(&mut app, &mut term, KeyCode::Char('x'))).collect());
            keystroke(&mut app, &mut term, KeyCode::Esc);
            // `$$` typed at the head of the file: in TeX every line below
            // turns to display math, so the rescan runs to the end, and
            // back again on the undo.
            app.buffer.cursor = crate::text::cursor::Cursor::new(0, 0);
            keystroke(&mut app, &mut term, KeyCode::Char('i'));
            keystroke(&mut app, &mut term, KeyCode::Char('$'));
            let opened = keystroke(&mut app, &mut term, KeyCode::Char('$'));
            keystroke(&mut app, &mut term, KeyCode::Esc);
            let undone = keystroke(&mut app, &mut term, KeyCode::Char('u'));
            report.push(format!(
                "{syntax:?}: open {open:?}, full redraw {redraw:?}, typed char {typed:?}, $$ on line 0 {opened:?}, its undo {undone:?}"
            ));
            // TeX may cost what `.txt` does, twice over at most: a
            // highlighter's price, not a walk of the document.
            if syntax == Syntax::Tex && !cfg!(debug_assertions) {
                let txt = typed_txt.expect("measured first");
                assert!(typed <= txt * 2 + Duration::from_millis(1), "{name}: typed char {typed:?}, .txt {txt:?}");
            }
            typed_txt = Some(typed);
        }
        eprintln!("perf_tex {name}: {}", report.join(" | "));
    }
}
