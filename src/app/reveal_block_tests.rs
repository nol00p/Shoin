use super::*;
use crate::test_support::app_with_config;
use ratatui::backend::TestBackend;
use ratatui::layout::Position;

const MATRIX: &str = "before\n\n$$\n\\begin{pmatrix}\na & b \\\\\nc & d \\\\\ne & f\n\\end{pmatrix}\n$$\nafter";

fn config() -> Config {
    let mut config = Config::default();
    config.layout.conceal = true;
    config.layout.typewriter = false;
    config.editor.scroll_off = 0;
    config
}

fn app(text: &str) -> App {
    let mut app = app_with_config(text, config());
    app.term_size = (60, 12);
    app.sync_after_input();
    app
}

fn key(app: &mut App, code: KeyCode) {
    app.on_key(KeyEvent::new(code, KeyModifiers::NONE));
    app.sync_after_input();
}

fn feed(app: &mut App, keys: &str) {
    for ch in keys.chars() {
        key(app, KeyCode::Char(ch));
    }
}

fn draw(app: &mut App) -> (Position, Vec<String>) {
    app.refresh_blocks();
    let (width, height) = app.term_size;
    let mut terminal = ratatui::Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|frame| frame::render(frame, app)).unwrap();
    let caret = terminal.get_cursor_position().unwrap();
    let buffer = terminal.backend().buffer();
    let rows = (0..height)
        .map(|y| (0..width).map(|x| buffer[(x, y)].symbol()).collect())
        .collect();
    (caret, rows)
}

fn click(app: &mut App, caret: Position) {
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: caret.x,
        row: caret.y,
        modifiers: KeyModifiers::NONE,
    });
    app.sync_after_input();
}

fn on(app: &mut App, text: &str) -> Position {
    let (caret, rows) = draw(app);
    assert!(rows[usize::from(caret.y)].contains(text), "caret {caret:?}\n{}", rows.join("\n"));
    caret
}

#[test]
fn normal_j_and_k_visit_every_row_of_a_block_taller_than_the_pane() {
    let rows: Vec<_> = (0..20).map(|i| format!("v{i:02} & w{i:02}")).collect();
    let source = format!("before\n\n$$\n\\begin{{pmatrix}}\n{}\n\\end{{pmatrix}}\n$$\nafter", rows.join(" \\\\\n"));
    let mut app = app(&source);
    on(&mut app, "before");
    feed(&mut app, "2j");
    for i in 0..20 {
        on(&mut app, &format!("v{i:02}"));
        assert_eq!(app.buffer.cursor.line, i + 4);
        feed(&mut app, "j");
    }
    on(&mut app, "after");
    for i in (0..20).rev() {
        feed(&mut app, "k");
        on(&mut app, &format!("v{i:02}"));
    }
    feed(&mut app, "gg");
    on(&mut app, "before");
    feed(&mut app, "G");
    on(&mut app, "after");

    let mut ending = self::app(source.strip_suffix("\nafter").unwrap());
    feed(&mut ending, "G");
    on(&mut ending, "v19");
    feed(&mut ending, "2k");
    on(&mut ending, "v17");
    feed(&mut ending, "j");
    on(&mut ending, "v18");
    feed(&mut ending, "10gg");
    on(&mut ending, "v05");
}

#[test]
fn click_and_insert_actions_use_the_math_rows_source() {
    for (action, line, col, needle) in [
        ("i", 5, 0, "c & d"),
        ("a", 5, 1, "c & d"),
        ("I", 5, 0, "c & d"),
        ("A", 5, 8, "c & d"),
        ("o", 6, 0, ""),
        ("O", 5, 0, ""),
    ] {
        let mut app = app(MATRIX);
        let (caret, rows) = draw(&mut app);
        let y = rows.iter().position(|row| row.contains("c  d")).unwrap();
        click(&mut app, Position::new(caret.x, y as u16));
        assert_eq!(on(&mut app, "c  d").y, y as u16);
        assert_eq!(app.buffer.cursor, Cursor::new(5, 0));
        feed(&mut app, action);
        assert_eq!(app.mode, Mode::Insert, "{action}");
        assert_eq!((app.buffer.cursor.line, app.buffer.cursor.col), (line, col), "{action}");
        on(&mut app, needle);
        assert!(!app.cache.borrow().is_concealed(app.buffer.cursor.line), "{action}");
        if matches!(action, "o" | "O") {
            feed(&mut app, "z");
        }
        key(&mut app, KeyCode::Esc);
        draw(&mut app);
        assert!(app.cache.borrow().math_row(2, 0).is_some(), "{action}");
    }
}

#[test]
fn fraction_parts_keep_their_source_lines() {
    let source = "before\n$$\n\\frac{\nnumerator\n}{\ndenominator\n}\n$$\nafter";
    let mut app = app(source);
    feed(&mut app, "j");
    on(&mut app, "numerator");
    assert_eq!(app.buffer.cursor.line, 3);
    feed(&mut app, "j");
    on(&mut app, "────");
    assert_eq!(app.buffer.cursor.line, 2);
    feed(&mut app, "j");
    on(&mut app, "denominator");
    assert_eq!(app.buffer.cursor.line, 5);
    feed(&mut app, "i");
    on(&mut app, "denominator");
    assert!(!app.cache.borrow().is_concealed(5));
}

#[test]
fn visual_shows_source_and_cursor_reveal_keeps_legacy_motion() {
    let mut app = app(MATRIX);
    feed(&mut app, "3j");
    on(&mut app, "c  d");
    feed(&mut app, "v");
    on(&mut app, "c & d");
    key(&mut app, KeyCode::Esc);
    on(&mut app, "c  d");

    let mut legacy: Config = toml::from_str("[layout]\nreveal = 'cursor'").unwrap();
    legacy.layout.typewriter = false;
    legacy.editor.scroll_off = 0;
    let mut legacy = app_with_config(MATRIX, legacy);
    legacy.term_size = (60, 12);
    legacy.sync_after_input();
    feed(&mut legacy, "2j");
    on(&mut legacy, "$$");
    assert_eq!(legacy.buffer.cursor.line, 2);
    feed(&mut legacy, "j");
    on(&mut legacy, "\\begin{pmatrix}");
}

#[test]
fn table_rows_keep_their_source_lines() {
    let mut app = app("before\n\n| left | right |\n| --- | --- |\n| one | two |\n| three | four |\n\nafter");
    feed(&mut app, "4j");
    on(&mut app, "one");
    feed(&mut app, "j");
    on(&mut app, "three");
    assert_eq!(app.buffer.cursor.line, 5);
    feed(&mut app, "ki");
    assert_eq!(app.mode, Mode::Insert);
    assert_eq!(app.buffer.cursor.line, 4);
    on(&mut app, "| one | two |");
}

#[test]
fn tex_math_rows_keep_source_lines_through_comment_and_number_removal() {
    let mut app = app("before\n\\begin{align}\na &= b \\\\\n% comment\nc &= d \\label{\n  number} \\\\\ne &= f\n\\end{align}\nafter");
    app.buffer.syntax = crate::text::buffer::Syntax::Tex;
    app.blocks = crate::render::markdown::block::BlockCache::build(
        &app.buffer, app.config.markdown.math, app.config.editor.tab_width,
    );
    app.sync_after_input();
    feed(&mut app, "2j");
    on(&mut app, "c = d");
    feed(&mut app, "i");
    assert_eq!(app.buffer.cursor.line, 4);
    on(&mut app, "c &= d");
}

#[cfg(unix)]
mod file_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let dir = std::env::temp_dir().join(format!(
                "shoin-reveal-blocks-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed),
            ));
            std::fs::create_dir(&dir).unwrap();
            Self(dir)
        }

        fn app(&self, source: &str, config: Config) -> App {
            let path = self.0.join("note.md");
            std::fs::write(&path, source).unwrap();
            let mut app = App::new(config, Some(path), None).unwrap();
            app.term_size = (60, 12);
            app.sync_after_input();
            app
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn random_operators_never_leave_block_fragments() {
        let fixture = Fixture::new();
        std::fs::write(fixture.0.join("frag.md"), "fragment\n").unwrap();
        let stub = fixture.0.join("renderer");
        std::fs::write(&stub, "#!/bin/sh\ncat >/dev/null\necho diagram\n").unwrap();
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o700)).unwrap();
        let blocks = [FRACTION, "```mermaid\ngraph TD\nA-->B\n```", "![[frag]]"];
        let mut seed = 217u64;
        let mut pick = |n: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            (seed >> 32) as usize % n
        };
        for _ in 0..24 {
            let mut parts = [blocks[0], blocks[1], blocks[2], "xx zz", "zz", "", "xx"];
            for i in 1..parts.len() {
                parts.swap(i, pick(i + 1));
            }
            let source = format!("{}\n", parts.join("\n"));
            let mut cfg = config();
            cfg.markdown.mermaid_renderer = Some(stub.to_string_lossy().into_owned());
            let mut a = fixture.app(&source, cfg);
            a.embed_mode = crate::transclude::Mode::Short;
            let deadline = Instant::now() + Duration::from_secs(5);
            a.term_size = (60, 32);
            let area = Rect::new(0, 0, 60, 32);
            for _ in 0..24 {
                while !frame::with_drawn_units(&a, area, |unit| {
                    (0..=a.buffer.last_line()).filter(|&i| unit(i).is_some_and(|r| r.start == i)).count() == 3
                }).unwrap() {
                    assert!(Instant::now() < deadline, "{source}");
                    draw(&mut a);
                    a.poll_mermaid();
                    std::thread::sleep(Duration::from_millis(2));
                }
                let line = pick(a.buffer.last_line() + 1);
                let col = pick(a.buffer.line_len(line).max(1));
                a.buffer.cursor = Cursor::new(line, col);
                a.forget_reading();
                let op = ["d", "c", "y"][pick(3)];
                let motions = ["j", "k", "$", "w", "e", "b", "G", "gg", "}", "{", "aw", "iw", op];
                let keys = format!("{op}{}{}", 1 + pick(6), motions[pick(motions.len())]);
                feed(&mut a, &keys);
                // Only plain text uses x, z and spaces. Strip intact blocks
                // on line boundaries and reject any remaining source.
                let after = text(&a);
                let mut rest = format!("\n{after}\n");
                for block in blocks {
                    rest = rest.replace(&format!("\n{block}\n"), "\n");
                }
                assert!(rest.chars().all(|c| "xz \n".contains(c)),
                    "{line}:{col} {keys} on {source:?} gave {after:?}");
                if a.mode == Mode::Insert {
                    key(&mut a, KeyCode::Esc);
                }
                if text(&a) != source {
                    feed(&mut a, "u");
                    assert_eq!(text(&a), source);
                }
            }
        }
    }

    #[test]
    fn word_back_from_embed_cannot_delete_preceding_text() {
        let fixture = Fixture::new();
        std::fs::write(fixture.0.join("frag.md"), "fragment one\nfragment two\n").unwrap();
        let source = "important text\n![[frag]]\nafter\n";
        let mut a = fixture.app(source, config());
        a.embed_mode = crate::transclude::Mode::Short;
        feed(&mut a, "jdb");
        assert_eq!(text(&a), source);
        assert!(flash(&a).contains("drawn block"));
    }

    #[test]
    fn pasted_embed_starts_on_its_own_first_row() {
        let fixture = Fixture::new();
        for name in ["alpha", "beta"] {
            std::fs::write(fixture.0.join(format!("{name}.md")), format!("{name} one\n{name} two\n")).unwrap();
        }
        let mut a = fixture.app("![[alpha]]\n\n![[beta]]\nend", config());
        a.embed_mode = crate::transclude::Mode::Short;
        feed(&mut a, "yy3G2j");
        on(&mut a, "beta two");
        feed(&mut a, "P");
        assert_eq!(a.buffer.cursor.line, 2);
        assert_eq!(draw(&mut a).0, {
            a.forget_reading();
            draw(&mut a).0
        });
    }

    #[test]
    fn click_after_hidden_search_uses_the_clicked_row() {
        let fixture = Fixture::new();
        std::fs::write(fixture.0.join("frag.md"), "fragment one\nfragment two\n").unwrap();
        let mut a = fixture.app("top\n[link](https://hidden)\n\n![[frag]]\nend", config());
        a.embed_mode = crate::transclude::Mode::Short;
        feed(&mut a, "/hidden");
        key(&mut a, KeyCode::Enter);
        assert!(!a.cursor_line_rendered());
        let (caret, rows) = draw(&mut a);
        let y = rows.iter().position(|row| row.contains("fragment two")).unwrap();
        click(&mut a, Position::new(caret.x, y as u16));
        on(&mut a, "fragment two");
    }

    #[test]
    fn expanded_embed_rows_share_the_editable_host_line() {
        let fixture = Fixture::new();
        std::fs::write(fixture.0.join("frag.md"), (1..=20).map(|i| format!("fragment {i:02}\n")).collect::<String>()).unwrap();
        let mut app = fixture.app("before\n\n![[frag]]\nafter", config());
        app.embed_mode = crate::transclude::Mode::Short;
        feed(&mut app, "18j");
        on(&mut app, "fragment 16");
        feed(&mut app, "k");
        on(&mut app, "fragment 15");
        feed(&mut app, "i");
        assert_eq!(app.buffer.cursor.line, 2);
        on(&mut app, "![[frag]]");
        key(&mut app, KeyCode::Esc);
        on(&mut app, "fragment 15");
    }

    #[test]
    fn mermaid_text_and_pictures_keep_their_rows_in_normal() {
        let fixture = Fixture::new();
        let stub = fixture.0.join("renderer");
        std::fs::write(&stub, r#"#!/bin/sh
cat >/dev/null
case "$*" in
  *png*) cat "$(dirname "$0")/diagram.png" ;;
  *) printf 'text diagram 1\ntext diagram 2\ntext diagram 3\n' ;;
esac
"#).unwrap();
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(fixture.0.join("diagram.png"), crate::test_support::sized_png(280, 96)).unwrap();
        for picture in [false, true] {
            let mut config = config();
            config.markdown.mermaid_renderer = Some(stub.to_string_lossy().into_owned());
            config.markdown.mermaid_graphics = picture;
            let mut app = fixture.app("before\n\n```mermaid\ngraph TD\nA-->B\nB-->C\n```\nafter", config);
            if picture {
                app.image_protocol = crate::image::Protocol::Kitty;
            }
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let (_, rows) = draw(&mut app);
                if (picture && !app.images.borrow().is_empty())
                    || (!picture && rows.iter().any(|row| row.contains("text diagram 3")))
                {
                    break;
                }
                assert!(Instant::now() < deadline, "{}", rows.join("\n"));
                if !app.poll_mermaid() {
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
            feed(&mut app, "3j");
            let target = if picture {
                let (caret, _) = draw(&mut app);
                let places = app.images.borrow();
                assert_eq!(caret, Position::new(places[0].x, places[0].y + 1));
                assert!(app.picture_caret.get());
                assert_eq!(app.buffer.cursor.line, 2);
                caret
            } else {
                let caret = on(&mut app, "text diagram 2");
                assert_eq!(app.buffer.cursor.line, 2);
                caret
            };
            feed(&mut app, "k");
            draw(&mut app);
            click(&mut app, target);
            assert_eq!(draw(&mut app).0, target);
            feed(&mut app, "i");
            if picture {
                on(&mut app, "```mermaid");
                assert!(app.images.borrow().is_empty());
            } else {
                on(&mut app, "```mermaid");
            }
            assert_eq!(app.buffer.cursor, Cursor::new(2, 0));
            key(&mut app, KeyCode::Esc);
            // Esc draws it again, the cursor on the row it left.
            if !picture {
                assert_eq!(draw(&mut app).0, target);
            }
        }
    }

    #[test]
    fn mermaid_and_embed_blocks_are_one_unit() {
        let fixture = Fixture::new();
        let stub = fixture.0.join("renderer");
        std::fs::write(&stub, "#!/bin/sh\ncat >/dev/null\nprintf 'text diagram 1\\ntext diagram 2\\n'\n").unwrap();
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut config = config();
        config.markdown.mermaid_renderer = Some(stub.to_string_lossy().into_owned());
        let source = "before\n\n```mermaid\ngraph TD\nA-->B\n```\nafter\n";
        let mut app = fixture.app(source, config);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !draw(&mut app).1.iter().any(|row| row.contains("text diagram 2")) {
            assert!(Instant::now() < deadline);
            if !app.poll_mermaid() {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        feed(&mut app, "3j");
        on(&mut app, "text diagram 2");
        for keys in ["x", "rq", "~", "J", "dw"] {
            feed(&mut app, keys);
            assert_eq!(app.buffer.rope.to_string(), source, "{keys}");
            assert_eq!(app.mode, Mode::Normal);
            assert!(flash(&app).contains("drawn block"), "{}", flash(&app));
        }
        feed(&mut app, "dd");
        assert_eq!(app.buffer.rope.to_string(), "before\n\nafter\n");
        feed(&mut app, "u");
        assert_eq!(app.buffer.rope.to_string(), source);

        std::fs::write(fixture.0.join("frag.md"), "fragment one\nfragment two\n").unwrap();
        let source = "before\n\n![[frag]]\nafter\n";
        let mut app = fixture.app(source, self::config());
        app.embed_mode = crate::transclude::Mode::Short;
        feed(&mut app, "4j");
        on(&mut app, "fragment two");
        feed(&mut app, "x");
        assert_eq!(app.buffer.rope.to_string(), source);
        assert!(flash(&app).contains("drawn block"), "{}", flash(&app));
        feed(&mut app, "dd");
        assert_eq!(app.buffer.rope.to_string(), "before\n\nafter\n");
    }
}

// What you see on a drawn block is one unit (#217, agreed 2026-12-11):
// linewise operators take all of its source lines, characterwise ones and
// single-character edits are refused with a flash.

const TWO_BLOCKS: &str = "top\n$$\n\\frac{a}{b}\n$$\nmid\n$$\n\\frac{c}{d}\n$$\nend";

fn flash(app: &App) -> String {
    app.flash.as_ref().and_then(|f| f.text.clone()).unwrap_or_default()
}

fn text(app: &App) -> String {
    app.buffer.rope.to_string()
}

fn register(app: &App) -> (String, bool) {
    app.registers.get(&'"').map(|r| (r.text.clone(), r.linewise)).unwrap_or_default()
}

#[test]
fn character_edits_on_a_drawn_row_are_refused() {
    for keys in ["x", "X", "s", "rz", "~", "J", "dw", "cw", "yw", "dl", "d$", "ciw", "gUU", "3x", ">w"] {
        let mut app = app(MATRIX);
        feed(&mut app, "3j");
        on(&mut app, "c  d");
        feed(&mut app, keys);
        assert_eq!(text(&app), MATRIX, "{keys}");
        assert_eq!(app.mode, Mode::Normal, "{keys}");
        assert!(flash(&app).contains("drawn block — press i to edit"), "{keys}: {}", flash(&app));
        // Still drawn, the cursor on the row it was on.
        on(&mut app, "c  d");
    }
}

#[test]
fn dd_on_a_drawn_row_deletes_the_whole_block_in_one_undo_step() {
    let mut app = app(MATRIX);
    feed(&mut app, "3j");
    on(&mut app, "c  d");
    feed(&mut app, "dd");
    assert_eq!(text(&app), "before\n\nafter");
    let (reg, linewise) = register(&app);
    assert!(linewise);
    assert_eq!(reg, "$$\n\\begin{pmatrix}\na & b \\\\\nc & d \\\\\ne & f\n\\end{pmatrix}\n$$\n");
    feed(&mut app, "u");
    assert_eq!(text(&app), MATRIX);
    // `p` on the line above puts it back whole.
    feed(&mut app, "gg3jddkp");
    assert_eq!(text(&app), MATRIX);
}

#[test]
fn dot_repeats_a_block_delete_and_counts_take_units() {
    let mut app = app(TWO_BLOCKS);
    feed(&mut app, "jdd");
    assert_eq!(text(&app), "top\nmid\n$$\n\\frac{c}{d}\n$$\nend");
    assert_eq!(app.buffer.cursor.line, 1);
    feed(&mut app, "j.");
    assert_eq!(text(&app), "top\nmid\nend");
    feed(&mut app, "u");
    assert_eq!(text(&app), "top\nmid\n$$\n\\frac{c}{d}\n$$\nend");

    // `2dd` is the block and the line after it.
    let mut app = self::app(TWO_BLOCKS);
    feed(&mut app, "j2dd");
    assert_eq!(text(&app), "top\n$$\n\\frac{c}{d}\n$$\nend");
    // `3dd` from `top`: a line, a block, a line.
    let mut app = self::app(TWO_BLOCKS);
    feed(&mut app, "3dd");
    assert_eq!(text(&app), "$$\n\\frac{c}{d}\n$$\nend");
}

#[test]
fn yy_and_p_copy_the_whole_block() {
    let mut app = app(TWO_BLOCKS);
    feed(&mut app, "jyy");
    assert_eq!(text(&app), TWO_BLOCKS);
    assert_eq!(register(&app), ("$$\n\\frac{a}{b}\n$$\n".into(), true));
    // `p` on a drawn row puts it after the block, `P` before it.
    feed(&mut app, "p");
    assert_eq!(text(&app), "top\n$$\n\\frac{a}{b}\n$$\n$$\n\\frac{a}{b}\n$$\nmid\n$$\n\\frac{c}{d}\n$$\nend");
    feed(&mut app, "u");
    feed(&mut app, "Gk");
    feed(&mut app, "P");
    assert_eq!(text(&app), "top\n$$\n\\frac{a}{b}\n$$\nmid\n$$\n\\frac{a}{b}\n$$\n$$\n\\frac{c}{d}\n$$\nend");
    // A characterwise register would go into hidden source: refused.
    let mut app = self::app(TWO_BLOCKS);
    feed(&mut app, "ywjp");
    assert_eq!(text(&app), TWO_BLOCKS);
    assert!(flash(&app).contains("drawn block"), "{}", flash(&app));
}

#[test]
fn cc_c_and_d_take_the_whole_block() {
    for (keys, mode) in [("cc", Mode::Insert), ("C", Mode::Insert), ("D", Mode::Normal)] {
        let mut app = app(TWO_BLOCKS);
        feed(&mut app, "j");
        feed(&mut app, keys);
        assert_eq!(app.mode, mode, "{keys}");
        let want = if mode == Mode::Insert {
            "top\n\nmid\n$$\n\\frac{c}{d}\n$$\nend"
        } else {
            "top\nmid\n$$\n\\frac{c}{d}\n$$\nend"
        };
        assert_eq!(text(&app), want, "{keys}");
        assert_eq!(register(&app), ("$$\n\\frac{a}{b}\n$$\n".into(), true), "{keys}");
    }
}

#[test]
fn line_motions_from_a_drawn_row_take_whole_blocks() {
    for (keys, want) in [
        ("jdj", "top\n$$\n\\frac{c}{d}\n$$\nend"),
        ("jdk", "mid\n$$\n\\frac{c}{d}\n$$\nend"),
        ("jd2j", "top\nend"),
        // Deleting the last lines keeps the newline before them, as on text.
        ("jdG", "top\n"),
        ("jdgg", "mid\n$$\n\\frac{c}{d}\n$$\nend"),
        // From a text line into a block takes the block too.
        ("5Gdj", "top\n$$\n\\frac{a}{b}\n$$\nend"),
        ("5Gdk", "top\n$$\n\\frac{c}{d}\n$$\nend"),
        ("j>>", "top\n    $$\n    \\frac{a}{b}\n    $$\nmid\n$$\n\\frac{c}{d}\n$$\nend"),
    ] {
        let mut app = app(TWO_BLOCKS);
        feed(&mut app, keys);
        assert_eq!(text(&app), want, "{keys}");
    }
    let mut app = app(TWO_BLOCKS);
    feed(&mut app, "jyj");
    assert_eq!(register(&app), ("$$\n\\frac{a}{b}\n$$\nmid\n".into(), true));
}

#[test]
fn table_cells_and_rows_edit_like_text() {
    let table = "before\n\n| left | right |\n| --- | --- |\n| one | two |\n| three | four |\n\nafter";
    let mut app = app(table);
    feed(&mut app, "4j");
    on(&mut app, "one");
    feed(&mut app, "2lx");
    assert_eq!(text(&app), table.replace("one", "ne"));
    feed(&mut app, "udd");
    assert_eq!(text(&app), table.replace("| one | two |\n", ""));
    on(&mut app, "three");
    feed(&mut app, "u");
    assert_eq!(text(&app), table);
    feed(&mut app, "02ldw");
    assert_eq!(text(&app), table.replace("one ", ""));
}

#[test]
fn with_reveal_cursor_operators_act_on_the_source() {
    let mut legacy: Config = toml::from_str("[layout]\nreveal = 'cursor'").unwrap();
    legacy.layout.typewriter = false;
    legacy.editor.scroll_off = 0;
    let mut app = app_with_config(MATRIX, legacy);
    app.term_size = (60, 12);
    app.sync_after_input();
    feed(&mut app, "2jx");
    assert_eq!(text(&app), MATRIX.replacen("$$", "$", 1));
    feed(&mut app, "ugg2jdd");
    assert_eq!(text(&app), MATRIX.replacen("$$\n", "", 1));
}

fn tall(rows: usize) -> String {
    let rows: Vec<_> = (0..rows).map(|i| format!("v{i:02} & w{i:02}")).collect();
    let tail: Vec<_> = (0..30).map(|i| format!("tail {i}")).collect();
    format!("Top\n\n$$\n\\begin{{pmatrix}}\n{}\n\\end{{pmatrix}}\n$$\n{}", rows.join(" \\\\\n"), tail.join("\n"))
}

#[test]
fn zt_zz_and_zb_place_the_drawn_row() {
    let mut app = app(&tall(30));
    let top = on(&mut app, "Top").y;
    feed(&mut app, "22j");
    on(&mut app, "v20");
    let mut at = |keys: &str| {
        feed(&mut app, keys);
        on(&mut app, "v20").y
    };
    let (zt, zb, zz) = (at("zt"), at("zb"), at("zz"));
    assert_eq!(zt, top);
    let height = app.viewport_height() as u16;
    assert_eq!(zb, top + height - 1);
    assert_eq!(zz, top + (height - 1) / 2);
}

#[test]
fn an_unfocused_pane_keeps_its_drawn_row() {
    let mut app = app(&tall(30));
    app.term_size = (120, 20);
    app.on_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL));
    feed(&mut app, "v");
    feed(&mut app, "22j");
    let caret = on(&mut app, "v20");
    let half = |x: u16| usize::from(x >= 60);
    let shown = |rows: &[String], side: usize| -> Vec<String> {
        // The status line below is the focused pane's.
        rows[..rows.len() - 1].iter().map(|row| row.chars().skip(side * 60).take(60).collect()).collect()
    };
    let (_, before) = draw(&mut app);
    let pane = shown(&before, half(caret.x));
    app.on_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL));
    feed(&mut app, "w");
    let (moved, after) = draw(&mut app);
    assert_ne!(half(moved.x), half(caret.x), "focus moved to the other pane");
    assert_eq!(shown(&after, half(caret.x)), pane, "{}", after.join("\n"));
}

fn ctrl(app: &mut App, c: char) {
    app.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL));
    app.sync_after_input();
}

#[test]
fn word_and_line_motions_treat_a_drawn_row_as_one_position() {
    let mut app = app(&tall(30));
    feed(&mut app, "7j");
    let caret = on(&mut app, "v05");
    let at = app.buffer.cursor;
    for keys in ["$", "0", "^", "l", "h", "3l", "fw"] {
        feed(&mut app, keys);
        assert_eq!(app.buffer.cursor, at, "{keys}");
        assert_eq!(on(&mut app, "v05"), caret, "{keys}");
    }
    feed(&mut app, "w");
    on(&mut app, "v06");
    feed(&mut app, "b");
    on(&mut app, "v05");
    feed(&mut app, "e");
    on(&mut app, "v06");
    feed(&mut app, "3W");
    on(&mut app, "v09");
    feed(&mut app, "2B");
    on(&mut app, "v07");
    // Off the end of the block, onto the lines after it.
    feed(&mut app, "G");
    feed(&mut app, "30k");
    on(&mut app, "v29");
    feed(&mut app, "w");
    on(&mut app, "tail 0");
}

#[test]
fn page_motions_and_screen_lines_land_on_drawn_rows() {
    let mut app = app(&tall(30));
    let top = on(&mut app, "Top").y;
    let height = app.viewport_height();
    feed(&mut app, "7j");
    on(&mut app, "v05");
    ctrl(&mut app, 'd');
    on(&mut app, &format!("v{:02}", 5 + height / 2));
    ctrl(&mut app, 'u');
    on(&mut app, "v05");
    ctrl(&mut app, 'f');
    on(&mut app, &format!("v{:02}", 5 + height));
    ctrl(&mut app, 'b');
    on(&mut app, "v05");

    feed(&mut app, "22j");
    on(&mut app, "v27");
    let (_, rows) = draw(&mut app);
    let first = rows[usize::from(top)].trim().to_string();
    let last = rows[usize::from(top) + height - 1].trim().to_string();
    let middle = rows[usize::from(top) + (height - 1) / 2].trim().to_string();
    for (keys, want, y) in [("H", &first, top), ("L", &last, top + height as u16 - 1), ("M", &middle, top + (height as u16 - 1) / 2)] {
        feed(&mut app, keys);
        let (caret, rows) = draw(&mut app);
        assert_eq!(caret.y, y, "{keys}");
        assert_eq!(rows[usize::from(y)].trim(), want, "{keys}");
        assert!(want.contains('v'), "{keys}: a matrix row, {want}");
    }

    // `{` from inside the block goes to the blank line above it.
    feed(&mut app, "{");
    assert_eq!(app.buffer.cursor.line, 1);
    feed(&mut app, "}");
    assert!(app.buffer.cursor.line > 1);
}

/// `j` and `k` in Normal mode on a 100,000-line note with a laid-out
/// matrix every ten lines: each move looks for drawn rows
/// ([`frame::drawn_motion`]), which syncs the render cache. Timed as the
/// event loop runs a key (the key, the caches, the frame), against the same
/// note with `reveal = "cursor"`, where no drawn row is looked for. Timings
/// mean little in a debug build, so it is ignored:
///
/// ```sh
/// cargo test --release -- --ignored perf_drawn_rows --nocapture
/// ```
#[test]
#[ignore]
fn perf_drawn_rows_large_doc() {
    use std::time::{Duration, Instant};
    let chunk = "Line with *some* text\nand more of it\n\nA paragraph\n$$\n\\begin{pmatrix}\na & b \\\\\nc & d\n\\end{pmatrix}\n$$\n";
    let doc = chunk.repeat(10_000);
    let time = |reveal: &str| {
        let mut config: Config = toml::from_str(&format!("[layout]\nreveal = '{reveal}'")).unwrap();
        config.layout.conceal = true;
        config.layout.typewriter = false;
        let mut app = app_with_config(&doc, config);
        app.term_size = (100, 40);
        let mut term = ratatui::Terminal::new(TestBackend::new(100, 40)).unwrap();
        app.sync_after_input();
        app.refresh_blocks();
        term.draw(|f| frame::render(f, &app)).unwrap();
        feed(&mut app, "50001G");
        let mut press = |c: char| {
            let t = Instant::now();
            app.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
            app.sync_after_input();
            app.refresh_blocks();
            app.refresh_focus();
            term.draw(|f| frame::render(f, &app)).unwrap();
            t.elapsed()
        };
        let median = |mut v: Vec<Duration>| {
            v.sort();
            v[v.len() / 2]
        };
        let j = median((0..41).map(|_| press('j')).collect());
        let k = median((0..41).map(|_| press('k')).collect());
        (j, k)
    };
    let (j, k) = time("insert");
    let (legacy_j, legacy_k) = time("cursor");
    eprintln!("100,000 lines with drawn blocks: j {j:?}, k {k:?}; reveal = cursor: j {legacy_j:?}, k {legacy_k:?}");
    if cfg!(debug_assertions) {
        return;
    }
    let limit = Duration::from_millis(10);
    assert!(j < limit && k < limit, "j {j:?}, k {k:?} at 100,000 lines");
}

#[test]
fn ctrl_e_and_ctrl_y_scroll_under_a_cursor_on_a_drawn_row() {
    let mut app = app(&tall(30));
    let top = usize::from(on(&mut app, "Top").y);
    feed(&mut app, "22j");
    let caret = on(&mut app, "v20");
    let first = |app: &mut App| draw(app).1[top].trim().to_string();
    let was = first(&mut app);
    ctrl(&mut app, 'e');
    // The page moved a row up under the cursor, which stayed on its row.
    assert_eq!(on(&mut app, "v20").y, caret.y - 1);
    assert_ne!(first(&mut app), was);
    ctrl(&mut app, 'y');
    assert_eq!(on(&mut app, "v20"), caret);
    assert_eq!(first(&mut app), was);
    // Scrolled until the row would leave the top, the cursor goes down a
    // drawn row at a time.
    for _ in 0..usize::from(caret.y) {
        ctrl(&mut app, 'e');
    }
    let (at, rows) = draw(&mut app);
    assert_eq!(usize::from(at.y), top, "{}", rows.join("\n"));
    assert!(rows[top].contains('v'), "{}", rows.join("\n"));
    assert!(app.buffer.cursor.line > 24, "on a later row's line");
}

const FRACTION: &str = "$$\n\\frac{a}{b}\n$$";

#[test]
fn counts_clamp_at_the_last_visible_unit() {
    for (source, keys) in [(format!("top\n{FRACTION}"), "d2j"), (format!("{FRACTION}\nend"), "Gd2k")] {
        let mut a = app(&source);
        feed(&mut a, keys);
        assert_eq!(text(&a), "", "{keys}");
    }
}

#[test]
fn character_edits_from_text_cannot_cut_a_block() {
    for keys in ["d2$", "c2$", "y2$", "2D", "2C", "J"] {
        let mut a = app(TWO_BLOCKS);
        feed(&mut a, keys);
        assert_eq!(text(&a), TWO_BLOCKS, "{keys}");
        assert!(flash(&a).contains("drawn block"), "{keys}");
    }
}

#[test]
fn paragraph_delete_keeps_the_separator() {
    let mut a = app(&format!("top\n{FRACTION}\n\nnext"));
    feed(&mut a, "jd}");
    assert_eq!(text(&a), "top\n\nnext");
}

#[test]
fn buffer_motions_within_a_block_take_it_whole() {
    for (source, keys, want) in [(format!("top\n{FRACTION}"), "jdG", "top\n"),
                                 (format!("{FRACTION}\nend"), "dgg", "end")] {
        let mut a = app(&source);
        feed(&mut a, keys);
        assert_eq!(text(&a), want, "{keys}");
    }
}

#[test]
fn folds_and_drawings_count_as_single_units() {
    for keys in ["3dd", "d2j"] {
        let mut a = app(&format!("{FRACTION}\n# Fold\nhidden\nmore\n# Next\ntail"));
        feed(&mut a, "4Gzcgg");
        assert_eq!(a.shown_step(3, true, 1), Some(6));
        feed(&mut a, keys);
        assert_eq!(text(&a), "tail", "{keys}");
    }
}

#[test]
fn whole_drawing_and_part_of_rendered_text_share_one_cut() {
    let source = format!("{FRACTION}\n**xx** zz");
    let mut a = app(&source);
    a.buffer.cursor = Cursor::new(3, 7);
    feed(&mut a, "d{");
    assert_eq!(text(&a), "zz");
    assert_eq!(register(&a), (format!("{FRACTION}\n**xx** "), false));
    feed(&mut a, "u");
    assert_eq!(text(&a), source);
}
