//! Expanding an `![[…]]` line for LIVE PREVIEW.
//!
//! An embed occupies exactly ONE rope line — the `![[…]]` itself — however many
//! screen rows it draws. The active line always renders raw, so
//! the cursor is on the `![[…]]` source whenever it is anywhere near the embed.
//! The cursor therefore cannot get *inside* expanded content. That gives
//! preview three properties:
//!
//!   * embedded regions are read-only — there is nothing there to edit;
//!   * motions traverse an embed as a single unit — it *is* a single line;
//!   * "attempting to edit inside one" cannot arise.
//!
//! `Buffer::readonly_ranges` stays empty, and stays where it is: it costs one
//! branch and it is the escape hatch if embeds ever become editable.

use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

use super::link::Link;
use super::Mode;
use crate::config::schema::TranscludeConfig;
use crate::config::schema::Config;
use crate::render::conceal::{ConcealCtx, ConcealMap};
use crate::render::layout::{char_window, phase, text_width, wrap_chars};
use crate::render::markdown::block::{classify, BlockKind, Carry, COMMONMARK_TAB};
use crate::render::theme::Theme;
use crate::render::StyledSpan;
use crate::render::diagrams::Diagrams;
use crate::render::mermaid::{PicturePreview, Preview, MAX_SOURCE_BYTES};

/// A picture an embed reserved room for. Shared bytes let different pane
/// layouts reuse a diagram raster from the renderer cache.
#[derive(Clone)]
pub struct Picture {
    /// The box, in cells. The pixels are fitted into exactly this.
    pub cols: u16,
    pub rows: u16,
    /// Ready to hand to `image::draw`, or empty for a format no protocol takes.
    pub payload: Arc<[u8]>,
    /// `image::kitty_id` of the payload, hashed once here rather than on
    /// every frame.
    pub id: u32,
}

/// One screen row of an expanded embed.
#[derive(Clone)]
pub enum Row {
    /// `╭ label ─────` — only when `transclude.border`.
    Top(String),
    /// A row of a line of the target, as drawn: its slice of the line's
    /// drawn text (concealed when the document's lines are) and the styles
    /// on it, counted from the row's first char. Then the line cell the row
    /// starts at, as far as its tabs' stops care (a [`phase`]; 0 for a row
    /// without a tab). Drawn alone, the row has lost the cells before it.
    Body(String, Vec<StyledSpan>, usize),
    /// A generated nested diagnostic, laid out and styled like a body row.
    BodyError(String, Vec<StyledSpan>, usize),
    /// `╰───────────`.
    Bottom,
    /// A diagnostic from a failed embed or diagram preview.
    Error(String),
    /// The FIRST row of a picture: it carries everything the painter needs, and
    /// the rows after it are `Reserved` blanks holding the space open. Split in
    /// two so the painter has exactly one row to key on — the top-left corner
    /// of the box, which is where the terminal wants the cursor.
    Image(Picture),
    /// A row of the picture's box. Drawn as spaces: whatever the terminal
    /// paints over them is the picture.
    Reserved,
    /// `photo.png · 800×600` under the picture, in the dim ink.
    Caption(String),
    /// Literal text from a Mermaid preview.
    Diagram(String),
    /// Caption and fallback label for a generated image.
    DiagramCaption { indent: u16 },
}

/// What a line of an embed draws: its text and the styles on it ([`drawn`]).
pub type Drawn = (String, Vec<StyledSpan>);

/// An expanded embed: what the `![[…]]` line draws instead of itself.
pub struct Expansion {
    pub rows: Vec<Row>,
}

impl Expansion {
    pub fn len(&self) -> usize {
        self.rows.len()
    }
}

/// A closed Mermaid fence and the rows occupied by its source expansion.
pub struct Diagram {
    rows: Range<usize>,
    pub source: String,
    indent: u16,
}

impl Diagram {
    /// The rows its source takes in the expansion it was found in.
    pub fn rows(&self) -> Range<usize> {
        self.rows.clone()
    }
}

/// Expand one link against the filesystem.
///
/// Only ONE level deep, deliberately: a nested `![[…]]` inside an embed stays
/// as its own text on screen. Preview is for reading what you are composing,
/// and recursing on every keystroke would put an unbounded file walk in the
/// render path. `:export` is the recursive one.
///
/// `draw` gives what a line of the target draws, styled and concealed (see
/// [`drawn`]), for a box that many cells wide. Its rows are cut from that
/// text, so they are drawn from the cells they were wrapped on, and its
/// tabs reach the stops counted from them, as a concealed line of the
/// document's own does.
#[allow(clippy::too_many_arguments)]
pub fn expand(
    link: &Link,
    from: &Path,
    cfg: &TranscludeConfig,
    measure: u16,
    mode: Mode,
    math: bool,
    tab: usize,
    draw: &dyn Fn(&str, &BlockKind, u16) -> Drawn,
) -> Expansion {
    expand_inner(link, from, cfg, measure, mode, math, tab, draw, None)
}

/// Expand a link and remember its closed Mermaid fences for async rendering.
#[allow(clippy::too_many_arguments)]
pub fn expand_with_diagrams(
    link: &Link,
    from: &Path,
    cfg: &TranscludeConfig,
    measure: u16,
    mode: Mode,
    math: bool,
    tab: usize,
    draw: &dyn Fn(&str, &BlockKind, u16) -> Drawn,
) -> (Expansion, Vec<Diagram>) {
    let mut diagrams = Vec::new();
    let expansion = expand_inner(link, from, cfg, measure, mode, math, tab, draw, Some(&mut diagrams));
    (expansion, diagrams)
}

#[allow(clippy::too_many_arguments)]
fn expand_inner(
    link: &Link,
    from: &Path,
    cfg: &TranscludeConfig,
    measure: u16,
    mode: Mode,
    math: bool,
    tab: usize,
    draw: &dyn Fn(&str, &BlockKind, u16) -> Drawn,
    mut diagrams: Option<&mut Vec<Diagram>>,
) -> Expansion {
    let label = link.label();
    let framed = cfg.border && mode.framed();
    // Framed embeds reserve two columns on each side.
    let inner = measure.saturating_sub(if framed { 4 } else { 0 }).max(8);

    // An image resolves like a note but expands into a PICTURE, so it forks
    // before the text path — `flatten_link` would read the bytes as prose.
    let root = super::compile::search_root(from, cfg);
    if let Ok(target) = super::link::resolve(link, from, &root) {
        if crate::image::looks_like_image(&target) {
            return picture(&target, label, link.alt(), measure, inner);
        }
    }

    // One shared path with `:export` — resolve, strip, extract, demote, and in
    // `long`/`full` recurse — so the preview cannot drift from the output
    // again. It did once: an embedded `# H1` showed at level one on screen and
    // came out demoted in the file.
    let body = match super::compile::flatten_link(link, from, cfg, mode.recurses()) {
        Ok(b) => b,
        Err(e) => return one_error(label, e.to_string(), measure),
    };

    let mut rows = Vec::new();
    if framed {
        rows.push(Row::Top(label));
    }
    // Classified as a document in its own right, so a fence opened inside the
    // embed closes inside it and cannot leak into the composition.
    let mut carry = Carry::default();
    let mut fence = None;
    let mut error_lines = body.error_lines.into_iter().peekable();
    for (i, line) in body.text.lines().enumerate() {
        let is_error = error_lines.next_if_eq(&i).is_some();
        let (kind, next) = classify(line, &carry, i == 0, math, COMMONMARK_TAB);
        carry = next;
        if diagrams.is_some() {
            match &kind {
                BlockKind::FenceOpen(info) if info.split_whitespace().next() == Some("mermaid") => {
                    let indent = line.bytes().take_while(|b| matches!(b, b' ' | b'\t')).count();
                    fence = Some((rows.len(), indent, text_width(&line[..indent], tab), String::new()));
                }
                BlockKind::FenceBody { .. } => {
                    if let Some((_, indent, _, source)) = &mut fence {
                        let prefix = line.bytes().take(*indent).take_while(|b| matches!(b, b' ' | b'\t')).count();
                        let body_line = &line[prefix..];
                        if body_line.len() >= MAX_SOURCE_BYTES.saturating_sub(source.len()) {
                            fence = None;
                        } else {
                            source.push_str(body_line);
                            source.push('\n');
                        }
                    }
                }
                BlockKind::FenceClose => {}
                _ => fence = None,
            }
        }
        // Wrapped here rather than at draw time: each wrapped row has to be a
        // row the cache can count, or the scroll arithmetic goes wrong.
        //
        // Wrapped on the line as drawn, concealed, and each row is a slice
        // of that same text and its styles: a row re-concealed from its
        // source alone would show the markers of a span the wrap cut (`**`
        // on both rows) and run past the box. A tab takes the cells to its
        // stop in it, the screen's rule, though the kind above counts it as
        // CommonMark's 4.
        let (shown, styles) = draw(line, &kind, inner);
        // Sliced from one char vector: skipping to each row's start from the
        // line's beginning walked a long line once per row it wraps to.
        let shown: Vec<char> = shown.chars().collect();
        let mut next = 0;
        for (a, b) in wrap_chars(&shown, inner, tab) {
            // The stops' phase only matters to a row with a tab; finding it
            // for every row walked a long line once per row.
            let at = if shown[a..b].contains(&'\t') { phase(&shown, a, tab) } else { 0 };
            let text = char_window(&shown, a, b);
            let styles = row_styles(&styles, &mut next, a, b);
            rows.push(if is_error { Row::BodyError(text, styles, at) } else { Row::Body(text, styles, at) });
        }
        if matches!(kind, BlockKind::FenceClose) {
            if let (Some(diagrams), Some((start, _, indent, source))) = (diagrams.as_deref_mut(), fence.take()) {
                diagrams.push(Diagram { rows: start..rows.len(), source, indent });
            }
        }
    }
    if rows.is_empty() || matches!(rows.last(), Some(Row::Top(_))) {
        rows.push(Row::Body(String::new(), Vec::new(), 0));
    }
    if framed {
        rows.push(Row::Bottom);
    }
    Expansion { rows }
}

/// What a line of an embed draws: its text and styles, with the document's
/// own rules, concealed when `layout.conceal` is on (a fence's rule
/// `measure` cells wide). An embedded line is never the active line (it is
/// not in this rope at all), so, like any line the cursor is not on, it
/// shows its finished form: an embedded `# Heading` reads as a heading.
pub fn drawn(text: &str, kind: &BlockKind, theme: &Theme, cfg: &Config, measure: u16) -> Drawn {
    let md = &cfg.markdown;
    let tab = cfg.editor.tab_width;
    let inline = crate::render::markdown::inline::scan_styled(text, md);
    let styled = crate::render::markdown::style_line_with(
        text,
        kind.clone(),
        crate::text::buffer::Syntax::Markdown,
        theme,
        md,
        &inline,
        tab,
    );
    if !cfg.layout.conceal {
        return (text.to_string(), styled);
    }
    let ctx = ConcealCtx { glyphs: &cfg.glyphs, theme, measure, tab_width: tab };
    ConcealMap::build(text, kind, &inline, &ctx).render(text, &styled)
}

/// The styles on chars `a..b` of a line, counted from `a`. The spans are
/// sorted and disjoint, and the rows come in order, so `next` (the first
/// span not yet left behind) only moves forward: the line's spans are
/// walked once, however many rows it wraps to.
fn row_styles(spans: &[StyledSpan], next: &mut usize, a: usize, b: usize) -> Vec<StyledSpan> {
    while spans.get(*next).is_some_and(|sp| sp.range.end <= a) {
        *next += 1;
    }
    spans[*next..]
        .iter()
        .take_while(|sp| sp.range.start < b)
        .filter(|sp| sp.range.start.max(a) < sp.range.end.min(b))
        .map(|sp| StyledSpan { range: sp.range.start.max(a) - a..sp.range.end.min(b) - a, style: sp.style })
        .collect()
}

/// Reuse the wrapped source rows for pending/failed diagrams and replace
/// completed fences with their previews. Returns the expansion
/// when anything changed it (`None` leaves `base` as it is) and the rows
/// each diagram takes in what is drawn: its replacement's, else its source's.
#[allow(clippy::too_many_arguments)]
pub fn mermaid_expansion(
    base: &Expansion,
    diagrams: &[Diagram],
    renderer: &Diagrams,
    executable: &str,
    measure: u16,
    picture_rows: u16,
    bordered: bool,
    graphics: bool,
    tab: usize,
) -> (Option<Expansion>, Vec<Range<usize>>) {
    let inner = measure.saturating_sub(if bordered { 4 } else { 0 });
    let mut output = Vec::new();
    let mut ranges = Vec::with_capacity(diagrams.len());
    let mut previous = 0;
    for diagram in diagrams {
        let room = inner.saturating_sub(diagram.indent);
        let mut replacement = Vec::new();
        if graphics {
            if let Some(PicturePreview::Ready(bytes)) = renderer.cached_png(executable, &diagram.source) {
                if let Some(picture) = crate::image::mermaid_picture(bytes, room, picture_rows) {
                    let rows = picture.rows;
                    replacement.push(Row::Image(picture));
                    replacement.extend((1..rows).map(|_| Row::Reserved));
                    replacement.push(Row::DiagramCaption { indent: diagram.indent });
                }
            }
        }
        if replacement.is_empty() {
            match renderer.cached(executable, &diagram.source) {
                Some(Preview::Ready(rows)) => {
                    let width = rows.iter().map(|row| crate::render::mermaid::row_width(row)).max().unwrap_or(0);
                    if width > 0 {
                        let indent = diagram.indent.min(inner.saturating_sub(1));
                        let pad = " ".repeat(usize::from(indent) + usize::from(room).saturating_sub(width) / 2);
                        replacement.extend(rows.iter().map(|row| Row::Diagram(format!("{pad}{row}"))));
                    }
                }
                Some(Preview::Failed(error)) => {
                    // Keep the source readable when the renderer is missing
                    // or rejects a diagram and show the reason at the fence.
                    output.extend_from_slice(&base.rows[previous..diagram.rows.start]);
                    let chars: Vec<char> = error.message().chars().collect();
                    for (start, end) in wrap_chars(&chars, inner.max(1), tab) {
                        output.push(Row::Error(char_window(&chars, start, end)));
                    }
                    previous = diagram.rows.start;
                }
                _ => {}
            }
        }
        if replacement.is_empty() {
            // Its source rows come over as they are, after what is already
            // out and the rows between.
            let at = output.len() + (diagram.rows.start - previous);
            ranges.push(at..at + diagram.rows.len());
        } else {
            output.extend_from_slice(&base.rows[previous..diagram.rows.start]);
            let at = output.len();
            output.extend(replacement);
            ranges.push(at..output.len());
            previous = diagram.rows.end;
        }
    }
    if output.is_empty() {
        return (None, diagrams.iter().map(Diagram::rows).collect());
    }
    output.extend_from_slice(&base.rows[previous..]);
    (Some(Expansion { rows: output }), ranges)
}

/// A picture is never taller than this, however tall its pixels are. A
/// portrait photograph would otherwise push the rest of the composition off the
/// screen, and an embed is a thing you read PAST.
const MAX_PICTURE_ROWS: u16 = 20;

/// Reserve room for an image and describe it.
///
/// The bytes are read once, here, rather than at paint time: this runs when the
/// line's cache entry is rebuilt, and painting runs every frame.
///
/// The caption is `alt · W×H` when the embed has alt text (`![[p.png|A barn]]`),
/// and the file's name in its place otherwise.
fn picture(path: &Path, label: String, alt: Option<&str>, measure: u16, inner: u16) -> Expansion {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => return one_error(label, e.to_string(), measure),
    };
    let Some(info) = crate::image::probe(&bytes) else {
        return one_error(label, "not an image this build can read".into(), measure);
    };
    let (cols, rows) = crate::image::fit(info, inner, MAX_PICTURE_ROWS);
    let name = match alt {
        Some(alt) => alt.to_string(),
        None => path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| label.clone()),
    };

    let mut out = vec![Row::Image(Picture {
        cols,
        rows,
        id: crate::image::kitty_id(&bytes),
        // A format no protocol accepts still gets its box and its caption —
        // it just never gets pixels, so there is nothing to send.
        payload: if info.sendable { bytes.into() } else { Arc::from([]) },
    })];
    out.extend((1..rows).map(|_| Row::Reserved));
    out.push(Row::Caption(format!("{name} · {}×{}", info.width, info.height)));
    Expansion { rows: out }
}

/// An unresolved embed, wrapped to the measure. A path long enough to overflow
/// is exactly the case where the message matters, so it must not be the case
/// where the message is cut off.
fn one_error(label: String, why: String, measure: u16) -> Expansion {
    let msg = format!("![[{label}]] — {why}");
    let chars: Vec<char> = msg.chars().collect();
    // Drawn by `screen_spans`, which leaves a tab out, so it is measured 0.
    let chars: Vec<char> = chars.into_iter().filter(|&c| c != '\t').collect();
    let rows = wrap_chars(&chars, measure.max(8), 1)
        .into_iter()
        .map(|(a, b)| Row::Error(char_window(&chars, a, b)))
        .collect();
    Expansion { rows }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// [`super::expand`] drawing every line raw.
    fn expand(
        link: &Link,
        from: &Path,
        cfg: &TranscludeConfig,
        measure: u16,
        mode: Mode,
        math: bool,
        tab: usize,
    ) -> Expansion {
        super::expand(link, from, cfg, measure, mode, math, tab, &|text, _, _| (text.to_string(), Vec::new()))
    }

    fn vault(tag: &str) -> PathBuf {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static N: AtomicUsize = AtomicUsize::new(0);
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let n = N.fetch_add(1, Ordering::Relaxed);
        let d = std::env::temp_dir().join(format!("shoin-pv-{tag}-{t}-{n}"));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn body_text(e: &Expansion) -> Vec<String> {
        e.rows
            .iter()
            .filter_map(|r| match r {
                Row::Body(t, _, _) => Some(t.clone()),
                _ => None,
            })
            .collect()
    }

    /// A long embedded line is walked once, not once per row it wraps to:
    /// a row without a tab does not look back for its stops' phase.
    #[test]
    fn a_long_embedded_line_without_tabs_expands_in_linear_time() {
        let d = vault("long");
        let long = "word ".repeat(20_000);
        std::fs::write(d.join("frag.md"), format!("{long}\n")).unwrap();
        let link = Link::parse("frag").unwrap();
        let theme = Theme::default();
        let mut raw = Config::default();
        raw.layout.conceal = false;
        let mut concealed = Config::default();
        concealed.layout.conceal = true;
        for cfg in [raw, concealed] {
            let draw = &|text: &str, kind: &BlockKind, w: u16| drawn(text, kind, &theme, &cfg, w);
            let t = std::time::Instant::now();
            let e = super::expand(&link, &d.join("note.md"), &TranscludeConfig::default(), 72, Mode::Short, true, 4, draw);
            let elapsed = t.elapsed();
            assert_eq!(body_text(&e).concat(), long);
            assert!(elapsed < std::time::Duration::from_millis(500), "{elapsed:?}");
            assert!(e.rows.iter().all(|r| !matches!(r, Row::Body(_, _, at) if *at != 0)));
        }
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn expands_a_target_with_a_labelled_border() {
        let d = vault("border");
        std::fs::write(d.join("frag.md"), "one\ntwo\n").unwrap();
        let link = Link::parse("frag").unwrap();

        let e = expand(&link, &d.join("note.md"), &TranscludeConfig::default(), 72, Mode::Short, true, 4);
        assert!(matches!(e.rows.first(), Some(Row::Top(l)) if l == "frag"));
        assert!(matches!(e.rows.last(), Some(Row::Bottom)));
        assert_eq!(body_text(&e), vec!["one", "two"]);

        // …and without one when the setting says so.
        let cfg = TranscludeConfig { border: false, ..Default::default() };
        let e = expand(&link, &d.join("note.md"), &cfg, 72, Mode::Short, true, 4);
        assert!(matches!(e.rows.first(), Some(Row::Body(..))));
        std::fs::remove_dir_all(&d).ok();
    }

    /// A missing target is an error ROW, never an empty expansion — the same
    /// rule `:export` follows, for the same reason.
    #[test]
    fn an_unresolved_embed_says_so_on_screen() {
        let d = vault("missing");
        let link = Link::parse("nope").unwrap();
        let e = expand(&link, &d.join("note.md"), &TranscludeConfig::default(), 72, Mode::Short, true, 4);
        assert_eq!(e.len(), 1, "short enough to fit one row");
        match &e.rows[0] {
            Row::Error(msg) => assert!(msg.contains("nope"), "{msg}"),
            _ => panic!("expected an error row"),
        }
        std::fs::remove_dir_all(&d).ok();
    }

    /// The ladder is none · short · rec · full, and `none` is what the editor
    /// did before preview existed. `off` still works — it was the first name.
    #[test]
    fn the_mode_names_read_as_a_ladder() {
        assert_eq!(Mode::parse("none"), Some(Mode::Off));
        assert_eq!(Mode::parse("off"), Some(Mode::Off));
        assert_eq!(Mode::parse("short"), Some(Mode::Short));
        assert_eq!(Mode::parse("rec"), Some(Mode::Rec));
        assert_eq!(Mode::parse("long"), Some(Mode::Rec), "the obvious word works");
        assert_eq!(Mode::parse("full"), Some(Mode::Full));
        assert_eq!(Mode::parse("sideways"), None);

        // The name shown back is the ladder's, whichever synonym was typed.
        assert_eq!(Mode::Off.name(), "none");
        assert_eq!(Mode::Rec.name(), "rec");

        assert!(!Mode::Off.is_on());
        assert!(Mode::Short.is_on() && !Mode::Short.recurses());
        assert!(Mode::Rec.recurses() && Mode::Rec.framed());
        assert!(Mode::Full.recurses() && !Mode::Full.framed());
        // `none` is the default: an editor should not pull in other people's
        // files until asked.
        assert_eq!(Mode::default(), Mode::Off);
        assert_eq!(
            Mode::parse(&TranscludeConfig::default().embed),
            Some(Mode::Off)
        );
    }

    /// The three on-modes are a ladder: `short` stops at the target, `rec`
    /// follows the target's own embeds, and `full` is `rec` with the frame off.
    #[test]
    fn the_modes_show_progressively_more() {
        let d = vault("modes");
        std::fs::write(d.join("inner.md"), "the innermost text\n").unwrap();
        std::fs::write(d.join("frag.md"), "outer text\n\n![[inner]]\n").unwrap();
        let link = Link::parse("frag").unwrap();
        let cfg = TranscludeConfig::default();
        let from = d.join("note.md");

        let short = expand(&link, &from, &cfg, 72, Mode::Short, true, 4);
        let body = body_text(&short).join("\n");
        assert!(body.contains("outer text"));
        assert!(!body.contains("the innermost text"), "short stops at the target");
        assert!(body.contains("![[inner]]"), "…leaving the nested link as text");
        assert!(matches!(short.rows.first(), Some(Row::Top(_))), "short is framed");

        let rec = expand(&link, &from, &cfg, 72, Mode::Rec, true, 4);
        let body = body_text(&rec).join("\n");
        assert!(body.contains("outer text"));
        assert!(body.contains("the innermost text"), "rec follows the nested embed");
        assert!(!body.contains("![[inner]]"), "…and consumes the link");
        assert!(matches!(rec.rows.first(), Some(Row::Top(_))), "rec is framed too");

        let full = expand(&link, &from, &cfg, 72, Mode::Full, true, 4);
        let body = body_text(&full).join("\n");
        assert!(body.contains("the innermost text"), "full recurses like rec");
        assert!(
            !full.rows.iter().any(|r| matches!(r, Row::Top(_) | Row::Bottom)),
            "…but drops the frame"
        );
        std::fs::remove_dir_all(&d).ok();
    }

    /// `full` is meant to be a live view of what `:export` writes, so the two
    /// must actually agree.
    #[test]
    fn full_matches_what_compile_would_write() {
        let d = vault("fullcmp");
        std::fs::write(d.join("inner.md"), "# Inner\n\ninner body\n").unwrap();
        std::fs::write(d.join("frag.md"), "# Outer\n\nouter body\n\n![[inner]]\n").unwrap();
        let from = d.join("note.md");
        std::fs::write(&from, "![[frag]]\n").unwrap();
        let cfg = TranscludeConfig::default();

        let shown = body_text(&expand(
            &Link::parse("frag").unwrap(),
            &from,
            &cfg,
            72,
            Mode::Full,
            true,
            4,
        ))
        .join("\n");
        let compiled = crate::transclude::compile::compile(&from, &cfg).unwrap();
        for line in shown.lines().filter(|l| !l.trim().is_empty()) {
            assert!(
                compiled.contains(line.trim()),
                "full shows {line:?}, which the compiled file does not"
            );
        }
        std::fs::remove_dir_all(&d).ok();
    }

    /// A preview must be a preview of the OUTPUT, not of the source. Two things
    /// used to differ and both made it lie: an embedded `# H1` showed at level
    /// one on screen and came out demoted in the compiled file, and a block id
    /// showed on screen and was stripped from the file.
    #[test]
    fn preview_shapes_its_content_the_way_compile_will() {
        let d = vault("agree");
        std::fs::write(d.join("frag.md"), "# Frag\n\nbody with an anchor ^abc\n").unwrap();
        let link = Link::parse("frag").unwrap();
        let cfg = TranscludeConfig::default();
        let from = d.join("note.md");

        let e = expand(&link, &from, &cfg, 72, Mode::Short, true, 4);
        let body = body_text(&e).join("\n");
        assert!(body.contains("## Frag"), "demoted by heading_offset, as compile does");
        assert!(!body.contains("^abc"), "block ids go, as compile does");
        assert!(body.contains("body with an anchor"), "…and the prose stays");

        // The two really do agree, not just each look right on their own.
        std::fs::write(&from, "![[frag]]\n").unwrap();
        let compiled = crate::transclude::compile::compile(&from, &cfg).unwrap();
        for line in body.lines().filter(|l| !l.trim().is_empty()) {
            assert!(
                compiled.contains(line.trim()),
                "preview shows {line:?}, which the compiled file does not"
            );
        }
        std::fs::remove_dir_all(&d).ok();
    }

    /// The embed is classified as its own document: a fence it opens closes
    /// inside it, and cannot swallow the composition below.
    #[test]
    fn an_embedded_fence_is_contained() {
        let d = vault("fence");
        std::fs::write(d.join("frag.md"), "```rust\nlet x = 1;\n```\nafter\n").unwrap();
        let link = Link::parse("frag").unwrap();
        // Each line is drawn under the kind it was classified as.
        let seen = std::cell::RefCell::new(Vec::new());
        let draw = |text: &str, kind: &BlockKind, _: u16| {
            seen.borrow_mut().push(kind.clone());
            (text.to_string(), Vec::new())
        };
        super::expand(&link, &d.join("note.md"), &TranscludeConfig::default(), 72, Mode::Short, true, 4, &draw);

        let kinds = seen.into_inner();
        let kinds: Vec<&BlockKind> = kinds.iter().collect();
        assert!(matches!(kinds[0], BlockKind::FenceOpen(_)));
        assert!(matches!(kinds[1], BlockKind::FenceBody { .. }));
        assert!(matches!(kinds[2], BlockKind::FenceClose));
        assert!(
            matches!(kinds[3], BlockKind::Paragraph),
            "the fence closed inside the embed"
        );
        std::fs::remove_dir_all(&d).ok();
    }

    /// The box's four columns are reserved only when a box is drawn: `full`
    /// never draws one, whatever `transclude.border` says, so its fence rules
    /// and its text run the whole measure.
    #[test]
    fn only_a_framed_embed_gives_its_border_four_columns() {
        use crate::render::layout::text_width;
        let d = vault("framed");
        let word = "abcdefghijklmnopqrst";
        std::fs::write(d.join("frag.md"), format!("```\ncode\n```\n{word}\n")).unwrap();
        let link = Link::parse("frag").unwrap();
        let theme = Theme::default();
        let mut cfg = Config::default();
        cfg.layout.conceal = true;
        let draw = &|text: &str, kind: &BlockKind, w: u16| drawn(text, kind, &theme, &cfg, w);
        for mode in [Mode::Short, Mode::Rec, Mode::Full] {
            for border in [false, true] {
                let tc = TranscludeConfig { border, ..Default::default() };
                let e = super::expand(&link, &d.join("note.md"), &tc, 20, mode, true, 4, draw);
                let rows = body_text(&e);
                let inner = if border && mode.framed() { 16 } else { 20 };
                let what = format!("{} border {border}: {rows:?}", mode.name());
                assert_eq!(text_width(&rows[0], 4), inner, "{what}");
                assert_eq!(text_width(&rows[2], 4), inner, "{what}");
                let text: Vec<&String> = rows[3..].iter().collect();
                if inner == 20 {
                    assert_eq!(text, [word], "{what}");
                } else {
                    assert_eq!(text, [&word[..16], &word[16..]], "{what}");
                }
            }
        }
        std::fs::remove_dir_all(&d).ok();
    }

    /// A rule glyph with a tab in it is sized by the cells the wrapper counts
    /// (the tab to its stop), so a concealed fence delimiter stays one row.
    #[test]
    fn a_rule_glyph_with_a_tab_keeps_a_fence_delimiter_on_one_row() {
        use crate::render::layout::text_width;
        let d = vault("tabrule");
        std::fs::write(d.join("frag.md"), "```\ncode\n```\n").unwrap();
        let link = Link::parse("frag").unwrap();
        let theme = Theme::default();
        let mut cfg = Config::default();
        cfg.layout.conceal = true;
        cfg.editor.tab_width = 4;
        cfg.glyphs.rule = "\u{2500}\t".into();
        let draw = &|text: &str, kind: &BlockKind, w: u16| drawn(text, kind, &theme, &cfg, w);
        for (border, measure) in [(true, 12), (false, 8)] {
            let tc = TranscludeConfig { border, ..Default::default() };
            let e = super::expand(&link, &d.join("note.md"), &tc, measure, Mode::Short, true, 4, draw);
            let rows = body_text(&e);
            assert_eq!(rows.len(), 3, "border {border}: {rows:?}");
            assert_eq!(text_width(&rows[0], 4), 8, "border {border}: {rows:?}");
            assert_eq!(text_width(&rows[2], 4), 8, "border {border}: {rows:?}");
        }
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn diagram_sources_track_only_closed_fences_and_their_wrapped_rows() {
        let d = vault("diagram-fences");
        std::fs::write(
            d.join("frag.md"),
            "~~~rust\n```mermaid\n~~~\n1. List\n\n   ~~~~mermaid\n   flowchart TD\n   A --> AReallyLongNodeName\n   ~~~~\n\n```mermaid\nunfinished\n",
        )
        .unwrap();
        let (expanded, diagrams) = expand_with_diagrams(
            &Link::parse("frag").unwrap(),
            &d.join("note.md"),
            &TranscludeConfig::default(),
            22,
            Mode::Short,
            true,
            4,
            &|text, _, _| (text.to_string(), Vec::new()),
        );
        assert_eq!(diagrams.len(), 1);
        assert_eq!(diagrams[0].source, "flowchart TD\nA --> AReallyLongNodeName\n");
        let rows = &expanded.rows[diagrams[0].rows.clone()];
        assert!(matches!(rows.first(), Some(Row::Body(text, _, _)) if text.trim_start().starts_with("~~~~mermaid")));
        assert!(matches!(rows.last(), Some(Row::Body(text, _, _)) if text.trim() == "~~~~"));
        assert!(rows.len() > 4, "the long body wraps inside the replacement range");
        assert!(body_text(&expanded).iter().any(|row| row == "unfinished"));
        std::fs::remove_dir_all(&d).ok();
    }

    #[cfg(unix)]
    #[test]
    fn diagram_preview_replaces_its_source_and_keeps_the_other_embed_rows() {
        use std::os::unix::fs::PermissionsExt;
        use std::time::{Duration, Instant};

        let d = vault("diagram-render");
        let executable = d.join("renderer");
        let renderer_path = executable.to_str().unwrap();
        std::fs::write(&executable, "#!/bin/sh\nprintf '%s\\n' '  A --> B'\n").unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(
            d.join("frag.md"),
            "before\n\n```mermaid\nflowchart LR\nA --> B\n```\n\nafter\n",
        )
        .unwrap();
        let (base, diagrams) = expand_with_diagrams(
            &Link::parse("frag").unwrap(),
            &d.join("note.md"),
            &TranscludeConfig::default(),
            36,
            Mode::Short,
            true,
            4,
            &|text, _, _| (text.to_string(), Vec::new()),
        );
        let mut renderer = Diagrams::default();
        assert!(mermaid_expansion(&base, &diagrams, &renderer, renderer_path, 36, 0, true, false, 4).0.is_none());
        renderer.request(renderer_path, &diagrams[0].source);
        let deadline = Instant::now() + Duration::from_secs(3);
        while renderer.cached(renderer_path, &diagrams[0].source).is_none() {
            assert!(Instant::now() < deadline, "renderer did not complete");
            std::thread::sleep(Duration::from_millis(5));
            renderer.poll();
        }
        let (expanded, ranges) = mermaid_expansion(&base, &diagrams, &renderer, renderer_path, 36, 0, true, false, 4);
        let expanded = expanded.unwrap();
        assert_eq!(ranges.len(), 1);
        assert!(ranges[0].clone().all(|i| matches!(expanded.rows[i], Row::Diagram(_))), "the range is the diagram's");
        assert!(matches!(expanded.rows.first(), Some(Row::Top(_))));
        assert!(matches!(expanded.rows.last(), Some(Row::Bottom)));
        assert!(expanded.rows.iter().any(|row| matches!(row, Row::Diagram(s) if s.ends_with("  A --> B"))));
        assert_eq!(body_text(&expanded), ["before", "", "", "after"]);
        let (narrow, ranges) = mermaid_expansion(&base, &diagrams, &renderer, renderer_path, 8, 0, true, false, 4);
        assert!(matches!(&narrow.unwrap().rows[ranges[0].start], Row::Diagram(text) if text == "  A --> B"));
        std::fs::remove_dir_all(&d).ok();
    }

    /// An empty target still draws something, so a border never collapses onto
    /// itself.
    #[test]
    fn an_empty_target_still_has_a_body_row() {
        let d = vault("empty");
        std::fs::write(d.join("frag.md"), "").unwrap();
        let link = Link::parse("frag").unwrap();
        let e = expand(&link, &d.join("note.md"), &TranscludeConfig::default(), 72, Mode::Short, true, 4);
        assert_eq!(e.len(), 3, "top, one blank body, bottom");
        std::fs::remove_dir_all(&d).ok();
    }

    /// A real 1x1 PNG. `probe` reads the header, so the fixture has to be one.
    const PNG: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89,
    ];

    /// `![[photo.png]]` reserves a BOX the shape of the picture, and captions
    /// it — it does not paste the bytes in as text.
    #[test]
    fn an_image_embed_reserves_room_and_says_what_it_is() {
        let d = vault("image");
        let mut png = PNG.to_vec();
        png[16..20].copy_from_slice(&400u32.to_be_bytes());
        png[20..24].copy_from_slice(&200u32.to_be_bytes());
        std::fs::write(d.join("photo.png"), &png).unwrap();
        let from = d.join("comp.md");

        let cfg = TranscludeConfig::default();
        let e = expand(&Link::parse("photo.png").unwrap(), &from, &cfg, 60, Mode::Full, true, 4);

        let first = e.rows.first().expect("a row");
        let Row::Image(pic) = first else {
            panic!("the first row carries the picture");
        };
        assert!(pic.cols > 0 && pic.rows > 0, "a box with room in it");
        assert!(!pic.payload.is_empty(), "a PNG goes to the terminal verbatim");
        assert_eq!(
            e.rows.iter().filter(|r| matches!(r, Row::Reserved)).count(),
            pic.rows as usize - 1,
            "the rows after the first hold the box open"
        );
        match e.rows.last() {
            Some(Row::Caption(c)) => {
                assert!(c.contains("photo.png"), "got {c:?}");
                assert!(c.contains("400×200"), "the caption states the pixels: {c:?}");
            }
            _ => panic!("a picture is captioned"),
        }
        assert!(
            !e.rows.iter().any(|r| matches!(r, Row::Body(..))),
            "no bytes were pasted in as prose"
        );
        std::fs::remove_dir_all(&d).ok();
    }

    /// `|text` captions a picture with its alt text; `|200`, `|200x100` and
    /// an empty `|` keep the file's name.
    #[test]
    fn alt_text_takes_the_names_place_in_the_caption() {
        let d = vault("alt");
        let mut png = PNG.to_vec();
        png[16..20].copy_from_slice(&400u32.to_be_bytes());
        png[20..24].copy_from_slice(&200u32.to_be_bytes());
        std::fs::write(d.join("photo.png"), &png).unwrap();
        let from = d.join("comp.md");
        let cfg = TranscludeConfig::default();
        let caption = |body: &str| match expand(&Link::parse(body).unwrap(), &from, &cfg, 60, Mode::Short, true, 4)
            .rows
            .last()
        {
            Some(Row::Caption(c)) => c.clone(),
            _ => panic!("{body}: no caption"),
        };
        assert_eq!(caption("photo.png|A red barn"), "A red barn \u{b7} 400\u{d7}200");
        for body in ["photo.png", "photo.png|200", "photo.png|200x100", "photo.png|"] {
            assert_eq!(caption(body), "photo.png \u{b7} 400\u{d7}200", "{body}");
        }
        std::fs::remove_dir_all(&d).ok();
    }

    /// A file that ends in `.png` and is not one says so, rather than drawing
    /// an empty box or a screen of binary.
    #[test]
    fn a_file_that_only_claims_to_be_an_image_is_an_error() {
        let d = vault("notimage");
        std::fs::write(d.join("fake.png"), b"# actually markdown\n").unwrap();
        let from = d.join("comp.md");
        let e = expand(
            &Link::parse("fake.png").unwrap(),
            &from,
            &TranscludeConfig::default(),
            60,
            Mode::Full,
            true,
            4,
        );
        assert!(matches!(e.rows.first(), Some(Row::Error(_))), "an error, not a box");
        std::fs::remove_dir_all(&d).ok();
    }

}
