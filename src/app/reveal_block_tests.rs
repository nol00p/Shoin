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
}
