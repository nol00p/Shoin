//! `.tex` buffers, phase 0 (`local/tex-spec.md`): TeX is detected, Markdown
//! is off in it, the Markdown verbs say they are not available, and Vim
//! editing works as anywhere else.

use super::*;
use crate::fs::open::syntax_for;
use crate::render::markdown::block::BlockKind;
use crate::text::buffer::Syntax;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;

const W: u16 = 60;
const H: u16 = 12;

/// A scratch directory, removed when the test is done with it.
struct Dir(PathBuf);

impl Dir {
    fn new(tag: &str) -> Dir {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static N: AtomicUsize = AtomicUsize::new(0);
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let n = N.fetch_add(1, Ordering::Relaxed);
        let d = std::env::temp_dir().join(format!("shoin-tex-{tag}-{t}-{n}"));
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// An app editing `name` in `dir`, holding `body`, concealment on.
fn open(dir: &Dir, name: &str, body: &str) -> App {
    let path = dir.0.join(name);
    std::fs::write(&path, body).unwrap();
    let mut config = Config::default();
    config.layout.conceal = true;
    let mut app = App::new(config, Some(path), None).unwrap();
    app.refresh_blocks();
    app
}

fn text(app: &App) -> String {
    app.buffer.rope.to_string()
}

fn feed(app: &mut App, keys: &str) {
    for c in keys.chars() {
        app.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        app.sync_after_input();
    }
}

fn key(app: &mut App, code: KeyCode) {
    app.on_key(KeyEvent::new(code, KeyModifiers::NONE));
    app.sync_after_input();
}

fn flash(app: &App) -> String {
    app.flash.as_ref().and_then(|f| f.text.clone()).unwrap_or_default()
}

/// The screen, one string per row, trailing spaces trimmed.
fn screen(app: &mut App) -> Vec<String> {
    app.refresh_blocks();
    let mut t = Terminal::new(TestBackend::new(W, H)).unwrap();
    t.draw(|f| crate::render::frame::render(f, app)).unwrap();
    let buf = t.backend().buffer().clone();
    (0..H)
        .map(|y| (0..W).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>().trim_end().to_string())
        .collect()
}

#[test]
fn tex_is_dot_tex_whatever_its_case_and_nothing_else() {
    let txt = [".txt".to_string()];
    for name in ["paper.tex", "PAPER.TEX", "a.b.Tex", "dir.md/x.tex"] {
        assert_eq!(syntax_for(Path::new(name), &txt), Syntax::Tex, "{name}");
    }
    for name in ["style.sty", "doc.cls", "refs.bib", "tex", "x.tex.md", "x.texi"] {
        assert_ne!(syntax_for(Path::new(name), &txt), Syntax::Tex, "{name}");
    }
    // Nothing else moved.
    assert_eq!(syntax_for(Path::new("a.MD"), &txt), Syntax::Markdown);
    assert_eq!(syntax_for(Path::new("a.txt"), &txt), Syntax::PlainProse);
    assert_eq!(syntax_for(Path::new("a.rs"), &txt), Syntax::None);
}

#[test]
fn a_tex_file_opens_as_tex_and_a_missing_one_too() {
    let d = Dir::new("open");
    let app = open(&d, "Paper.TEX", "\\section{A}\n");
    assert_eq!(app.buffer.syntax, Syntax::Tex);
    let app = App::new(Config::default(), Some(d.0.join("new.tex")), None).unwrap();
    assert_eq!(app.buffer.syntax, Syntax::Tex, "a file still to write is TeX too");
}

/// `:saveas` into and out of `.tex` changes what the buffer is, and the
/// block classification follows on the next refresh.
#[test]
fn saveas_switches_into_and_out_of_tex() {
    let d = Dir::new("saveas");
    let mut app = open(&d, "note.md", "- item\n");
    assert!(matches!(app.blocks.kinds[0], BlockKind::ListItem { .. }));

    app.run_command(&format!("saveas {}", d.0.join("x.tex").display()));
    assert_eq!(app.buffer.syntax, Syntax::Tex);
    app.refresh_blocks();
    assert_eq!(app.blocks.kinds[0], BlockKind::Paragraph, "no Markdown structure in TeX");

    app.run_command(&format!("saveas {}", d.0.join("back.md").display()));
    assert_eq!(app.buffer.syntax, Syntax::Markdown);
    app.refresh_blocks();
    assert!(matches!(app.blocks.kinds[0], BlockKind::ListItem { .. }), "a list again");
    assert_eq!(std::fs::read_to_string(d.0.join("x.tex")).unwrap(), "- item\n");
}

/// A tree rename across `.tex` changes the buffer's kind; one that stays on
/// the same side leaves it alone.
#[test]
fn a_rename_across_tex_changes_the_kind() {
    let d = Dir::new("rename");
    let mut app = open(&d, "a.md", "**x**\n");
    let tex = app.move_path(&d.0.join("a.md"), &d.0.join("a.tex")).unwrap().unwrap();
    assert_eq!(app.buffer.path.as_deref(), Some(tex.as_path()));
    assert_eq!(app.buffer.syntax, Syntax::Tex);
    app.move_path(&tex, &d.0.join("b.TEX")).unwrap();
    assert_eq!(app.buffer.syntax, Syntax::Tex);
    app.move_path(&d.0.join("b.TEX"), &d.0.join("b.md")).unwrap();
    assert_eq!(app.buffer.syntax, Syntax::Markdown);
    // `.md` → `.txt` keeps the styling it had, as before.
    app.move_path(&d.0.join("b.md"), &d.0.join("b.txt")).unwrap();
    assert_eq!(app.buffer.syntax, Syntax::Markdown);
}

/// Off the cursor's line, with concealment on, Markdown still shows as
/// written: no heading, no bold, no list, no embed. (`$$` is TeX's too:
/// `tex_math_tests`.)
#[test]
fn markdown_stays_raw_in_tex() {
    let d = Dir::new("raw");
    std::fs::write(d.0.join("other.md"), "EMBEDDED BODY\n").unwrap();
    let body = "\\documentclass{article}\n# Heading\n**x** and _y_\n- item\n![[other]]\n";
    let mut app = open(&d, "p.tex", body);
    app.run_command("embed full");
    let rows = screen(&mut app);
    let all = rows.join("\n");
    for raw in ["# Heading", "**x** and _y_", "- item", "![[other]]"] {
        assert!(rows.iter().any(|r| r.contains(raw)), "{raw:?} not shown raw:\n{all}");
    }
    assert!(!all.contains("EMBEDDED BODY"), "the embed expanded:\n{all}");
    for k in &app.blocks.kinds {
        assert!(matches!(k, BlockKind::Paragraph | BlockKind::Blank), "{k:?}");
    }

    // The same text in a `.md` is drawn as Markdown: the test can tell.
    let mut md = open(&d, "p.md", body);
    md.run_command("embed full");
    let shown = screen(&mut md).join("\n");
    assert!(!shown.contains("# Heading") && shown.contains("EMBEDDED BODY"), "{shown}");
}

/// Every Markdown verb leaves a `.tex` file as it was and says why.
#[test]
fn markdown_verbs_are_refused_in_tex() {
    let d = Dir::new("verbs");
    let body = "word one\n- [ ] item\n| a | b |\n|---|---|\n[[note]]\n";
    let mut app = open(&d, "p.tex", body);
    for keys in ["gb", "gi", "gh", "gk", "gl", "gt", "ga", "g0", "g1", "g6", "gf", "viwgb"] {
        app.flash = None;
        feed(&mut app, keys);
        key(&mut app, KeyCode::Esc);
        assert_eq!(text(&app), body, "{keys} changed the text");
        assert!(flash(&app).contains("not available in .tex files"), "{keys}: {:?}", flash(&app));
    }
    // The list verbs, on the item line, by key and by command.
    feed(&mut app, "j");
    for action in [
        Action::ListItemMove { down: true },
        Action::ListShift { outdent: false },
        Action::FixList,
        Action::ClearHeading,
    ] {
        app.flash = None;
        app.run(Command::bare(action.clone()));
        assert_eq!(text(&app), body, "{action:?} changed the text");
        assert!(flash(&app).contains("not available"), "{action:?}: {:?}", flash(&app));
    }
    for cmd in ["fixlist", "export html", "export md"] {
        app.flash = None;
        app.run_command(cmd);
        assert!(flash(&app).contains("not available in .tex files"), "{cmd}: {:?}", flash(&app));
        assert!(matches!(app.flash.as_ref().map(|f| &f.kind), Some(crate::app::FlashKind::Error)));
    }
    assert!(!d.0.join("p.html").exists() && !d.0.join("p.md").exists(), "nothing exported");
    // Insert-mode Tab on the item is a Tab, not a list shift.
    feed(&mut app, "0i");
    key(&mut app, KeyCode::Tab);
    key(&mut app, KeyCode::Esc);
    let item = text(&app).lines().nth(1).unwrap().to_string();
    assert!(item.ends_with("- [ ] item") && item.len() > "- [ ] item".len(), "{item:?}");
}

/// A refusal is only TeX's: the same keys still work in Markdown.
#[test]
fn markdown_verbs_still_work_in_markdown() {
    let d = Dir::new("md");
    let mut app = open(&d, "p.md", "word\n");
    feed(&mut app, "gb");
    assert_eq!(text(&app), "**word**\n");
    let mut app = open(&d, "p.txt", "word\n");
    feed(&mut app, "g1");
    assert_eq!(text(&app), "# word\n", "a .txt file keeps what it had");
}

/// Plain Vim editing: operators, `:s`, search, registers, undo, Enter
/// (which continues no list), and a save that writes the bytes typed.
#[test]
fn vim_editing_works_in_tex() {
    let d = Dir::new("vim");
    let body = "\\begin{itemize}\n- \\item one\n\\end{itemize}\n% note\n";
    let mut app = open(&d, "p.tex", body);
    feed(&mut app, "jddp");
    assert_eq!(text(&app), "\\begin{itemize}\n\\end{itemize}\n- \\item one\n% note\n");
    feed(&mut app, "uu");
    assert_eq!(text(&app), body);
    app.run_command("%s/itemize/enumerate/g");
    assert_eq!(text(&app), body.replace("itemize", "enumerate"));
    feed(&mut app, "u/note");
    key(&mut app, KeyCode::Enter);
    assert_eq!(app.buffer.cursor.line, 3);
    feed(&mut app, "yyP");
    assert_eq!(text(&app).lines().filter(|l| *l == "% note").count(), 2);
    feed(&mut app, "u");
    // Enter after a `- ` line lays down no marker.
    feed(&mut app, "ggjA");
    key(&mut app, KeyCode::Enter);
    feed(&mut app, "two");
    key(&mut app, KeyCode::Esc);
    assert_eq!(text(&app).lines().nth(2), Some("two"));
    app.run_command("w");
    assert_eq!(std::fs::read_to_string(d.0.join("p.tex")).unwrap(), text(&app));
    assert_eq!(app.buffer.syntax, Syntax::Tex);
}

/// A refused verb is not a change: `.` still repeats the one before it.
#[test]
fn a_refusal_leaves_dot_alone() {
    let d = Dir::new("dot");
    let mut app = open(&d, "p.tex", "a\nb\nc\nd\n");
    feed(&mut app, "ddgb.");
    assert_eq!(text(&app), "c\nd\n");
}

// ------------------------------------------------------------- phase 1

/// The screen's cells, for checking colours.
fn cells(app: &mut App) -> ratatui::buffer::Buffer {
    app.refresh_blocks();
    let mut t = Terminal::new(TestBackend::new(W, H)).unwrap();
    t.draw(|f| crate::render::frame::render(f, app)).unwrap();
    t.backend().buffer().clone()
}

/// Where `needle` is first drawn: (column, row) of its first cell.
fn find(buf: &ratatui::buffer::Buffer, needle: &str) -> (u16, u16) {
    for y in 0..H {
        let row: String = (0..W).map(|x| buf[(x, y)].symbol().to_string()).collect();
        if let Some(at) = row.find(needle) {
            return (row[..at].chars().count() as u16, y);
        }
    }
    let rows: Vec<String> = (0..H).map(|y| (0..W).map(|x| buf[(x, y)].symbol().to_string()).collect()).collect();
    panic!("{needle:?} not drawn:\n{}", rows.join("\n"));
}

/// The foreground every cell of `needle` is drawn in, which must be one.
fn fg_of(buf: &ratatui::buffer::Buffer, needle: &str) -> ratatui::style::Color {
    let (x, y) = find(buf, needle);
    let fg = buf[(x, y)].fg;
    for i in 0..needle.chars().count() as u16 {
        assert_eq!(buf[(x + i, y)].fg, fg, "{needle:?} is not drawn in one colour");
    }
    fg
}

/// One small document, drawn: each token in the slot the spec gives it, the
/// body text in the text colour, and a Markdown-looking line left alone.
#[test]
fn a_tex_document_is_drawn_highlighted() {
    let d = Dir::new("frame");
    let body = "\\documentclass{article}\n\\section{Intro}\nSome text, 5\\% % note\nx & y ~ z\n$a+b$ and **not bold**\n\\begin{verbatim}\n% raw $x$\n\\end{verbatim}\n";
    let mut app = open(&d, "p.tex", body);
    let buf = cells(&mut app);
    let th = app.theme.clone();
    let rt = |c: crate::render::theme::Color| c.to_ratatui();
    assert_eq!(fg_of(&buf, "\\documentclass"), rt(th.syntax_keyword));
    assert_eq!(fg_of(&buf, "{"), rt(th.syntax_punct));
    assert_eq!(fg_of(&buf, "article"), rt(th.text));
    let (x, y) = find(&buf, "Intro");
    assert!(buf[(x, y)].modifier.contains(ratatui::style::Modifier::BOLD), "a section title is bold");
    assert_eq!(buf[(x, y)].fg, rt(th.text));
    assert_eq!(fg_of(&buf, "\\%"), rt(th.syntax_keyword));
    assert_eq!(fg_of(&buf, "% note"), rt(th.syntax_comment));
    // Drawn off the cursor's line (phase 2), in the math colour.
    assert_eq!(fg_of(&buf, "a+b"), rt(th.code));
    assert_eq!(fg_of(&buf, "**not bold**"), rt(th.text), "Markdown stays text");
    assert_eq!(fg_of(&buf, "verbatim"), rt(th.syntax_function));
    let (x, y) = find(&buf, "% raw $x$");
    assert_eq!((buf[(x, y)].fg, buf[(x, y)].bg), (rt(th.code), rt(th.code_bg)), "verbatim body");
    assert_eq!(fg_of(&buf, "&"), rt(th.syntax_punct));
    assert_eq!(fg_of(&buf, "~"), rt(th.syntax_punct));
}

/// Typing that opens or closes a region restyles the lines below it, and
/// the kept render cache styles every line as a fresh one would.
#[test]
fn an_edit_that_opens_or_closes_verbatim_restyles_what_follows() {
    let d = Dir::new("restyle");
    // Long enough to span several rope chunks: the render cache then
    // re-reads only the edited lines' text, and the lines below keep their
    // entries unless their entering state is checked.
    let filler = "filler \\cmd{arg} % c\n".repeat(300);
    let body = format!("intro\n\\begin{{verbatim}}\n% raw\n\\end{{verbatim}}\n% after\n\\emph{{x}}\n{filler}");
    let mut app = open(&d, "p.tex", &body);
    let comment = app.theme.syntax_comment.to_ratatui();
    let code = app.theme.code.to_ratatui();
    assert_eq!(fg_of(&cells(&mut app), "% after"), comment);
    // Break the closer: everything below is verbatim now.
    feed(&mut app, "4G0lx");
    assert_eq!(text(&app).lines().nth(3), Some("\\nd{verbatim}"));
    let buf = cells(&mut app);
    assert_eq!(fg_of(&buf, "% after"), code);
    assert_eq!(fg_of(&buf, "\\emph"), code);
    same_as_fresh(&mut app);
    // Mend it: back as it was.
    feed(&mut app, "u");
    let buf = cells(&mut app);
    assert_eq!(fg_of(&buf, "% after"), comment);
    assert_eq!(fg_of(&buf, "\\emph"), app.theme.syntax_keyword.to_ratatui());
    same_as_fresh(&mut app);
    // Type inside the body, then after the closer.
    feed(&mut app, "3GA $y$");
    key(&mut app, KeyCode::Esc);
    feed(&mut app, "5GA \\cmd");
    key(&mut app, KeyCode::Esc);
    let buf = cells(&mut app);
    assert_eq!(fg_of(&buf, "% raw $y$"), code, "typed into the body: still verbatim");
    assert_eq!(fg_of(&buf, "% after \\cmd"), comment, "typed after the closer: still a comment");
    same_as_fresh(&mut app);
    // Open a display block mid-file, then close it.
    feed(&mut app, "ggo\\[");
    key(&mut app, KeyCode::Esc);
    assert_eq!(fg_of(&cells(&mut app), "\\begin"), code, "inside \\[ the opener is math");
    same_as_fresh(&mut app);
    feed(&mut app, "o\\]");
    key(&mut app, KeyCode::Esc);
    assert_eq!(fg_of(&cells(&mut app), "\\begin"), app.theme.syntax_keyword.to_ratatui());
    same_as_fresh(&mut app);
}

/// The render cache kept across the edits styles each line as a fresh one.
fn same_as_fresh(app: &mut App) {
    app.refresh_blocks();
    let mut cache = app.cache.borrow_mut();
    let measure = cache.measure();
    cache.sync(app, measure);
    let mut fresh = crate::render::cache::RenderCache::default();
    fresh.sync(app, measure);
    for line in 0..app.buffer.line_count() {
        assert_eq!(
            cache.entry(line).map(|e| &e.styled),
            fresh.entry(line).map(|e| &e.styled),
            "line {line}: {:?}",
            app.buffer.line_text(line)
        );
    }
}

/// `` ` `` and `'` do not pair in TeX (``` ``quote'' ```); brackets still do,
/// and Markdown pairs all of them as before.
#[test]
fn backtick_and_quote_do_not_auto_pair_in_tex() {
    let d = Dir::new("pair");
    let mut app = open(&d, "p.tex", "\n");
    app.config.editor.auto_pair = true;
    feed(&mut app, "i``x''");
    key(&mut app, KeyCode::Esc);
    assert_eq!(text(&app), "``x''\n");
    feed(&mut app, "o'");
    key(&mut app, KeyCode::Backspace);
    feed(&mut app, "` ({[");
    key(&mut app, KeyCode::Esc);
    assert_eq!(text(&app).lines().nth(1), Some("` ({[]})"));

    let mut md = open(&d, "p.md", "\n");
    md.config.editor.auto_pair = true;
    feed(&mut md, "i`");
    key(&mut md, KeyCode::Esc);
    feed(&mut md, "o'");
    key(&mut md, KeyCode::Esc);
    assert_eq!(text(&md), "``\n''\n");
}

/// `:help tex` opens Files at the TeX entry.
#[test]
fn help_tex_finds_the_entry() {
    let d = Dir::new("help");
    let mut app = open(&d, "p.tex", "x\n");
    app.run_command("help tex");
    let help = app.help.as_ref().expect("help open");
    assert_eq!(help.cats[help.cat].name, "Files");
    assert!(help.status.is_none());
    let rows = help.rows();
    let at = help.mark.expect("a row marked");
    assert!(rows[at].plain().contains("TeX files"), "{:?}", rows[at].plain());
    assert!(rows[at + 1].plain().contains(".tex"), "{:?}", rows[at + 1].plain());
}
