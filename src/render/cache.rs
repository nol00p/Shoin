//! The per-line render cache: draw only what changed.
//!
//! Rendering a line is expensive: an inline scan, a styled-span cover, a
//! conceal map, and a soft wrap. None of it depends on the frame — only on the
//! line's own text, its block kind, the theme/config, and the measure. So it is
//! computed once per line and kept until one of those changes.
//!
//! THE VALIDITY RULE, in order of cost:
//!   1. Same buffer revision, style key and measure → nothing to check at all.
//!   2. Otherwise the text the entries were built from (a clone of the rope,
//!      which shares its chunks) is compared with the buffer's by chunk, which
//!      finds the lines an edit touched without reading the rest. Entries
//!      below them are SPLICED to follow the edit's line shift, so they keep
//!      matching their (renumbered) source instead of re-parsing the rest of
//!      the document.
//!   3. Every entry is then checked against its block kind (and, in a TeX
//!      buffer, the highlighter state entering the line), and those inside
//!      the touched lines are VERIFIED against their source line by comparing
//!      chars straight off the rope (no allocation). A line outside them is
//!      known to hold the same text, so reading it again would only confirm
//!      that — and at 100,000 lines that confirmation was ~20 ms a keystroke.
//!
//! A laid-out display math block (#77) breaks "a function of the line's own
//! text": its layout depends on every line of the block. It is kept on the
//! opening line's entry as a `MathLayout`, keyed by the build serials (`id`) of
//! the block's other lines. Any edit to one of them rebuilds that line's entry,
//! which gives it a new serial, so the key no longer matches and the block is
//! laid out again the next time it is shown; the opening line's own text, the
//! measure and the style key reach it through the entry itself, which is
//! rebuilt when any of them moves. An unchanged block is checked by comparing
//! a few integers, and laid out once.
//!
//! What is NOT cached here is anything frame-local: focus dim, the search
//! highlight, the Visual selection, the command-box dim. Those are overlays
//! applied to a clone of the cached spans, for VISIBLE lines only — which is
//! what keeps the expensive work O(viewport) while the row index stays O(lines).

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::Arc;

use ratatui::layout::Size;

use crate::app::{App, BufferState};
use crate::render::pane::PaneId;
use crate::config::schema::{GlyphConfig, MarkdownConfig};
use crate::render::conceal::{ActiveSet, ConcealCtx, ConcealMap};
use crate::render::indent::{self, guides_for};
use crate::render::hidden::{self, Hidden};
use crate::render::layout::{
    content_column, no_wrap, tab_stop, text_width, wrap_hanging, wrap_with_inset, RowSource, VisualRow, MIN_WRAP_WIDTH,
};
use crate::render::markdown::{self, block::{BlockKind, Open}, inline::InlineSpan};
use crate::render::mermaid::{PicturePreview, Preview, MAX_SOURCE_BYTES};
use crate::render::tex::TexCont;
use crate::render::theme::Theme;
use crate::transclude::preview::{self, Diagram, Expansion, Picture};
use crate::render::StyledSpan;
use crate::text::buffer::{shared_ends, shares_chunks, Buffer, Syntax};

/// One line's cached parse: everything that survives between frames.
pub struct LineEntry {
    /// The source text this entry was built from — the verification key.
    pub source: String,
    /// The block kind it was built under; a change here re-parses the line.
    pub block: BlockKind,
    /// In a TeX buffer, the highlighter's state entering the line
    /// ([`tex_cont`]), which the block kind does not say; a change here
    /// re-parses the line too. Always `None` in any other buffer.
    pub tex: TexCont,
    /// Base styled spans in SOURCE coordinates, before any frame overlay.
    pub styled: Vec<StyledSpan>,
    /// The line's conceal map (empty ops when nothing conceals).
    pub cmap: ConcealMap,
    /// Wrap ranges of `source` at the cached measure.
    wrap_raw: Vec<(usize, usize)>,
    /// Wrap ranges of `concealed` at the cached measure.
    wrap_concealed: Vec<(usize, usize)>,
    /// Source prefix width minus concealed prefix width.
    pub leading_shift: i32,
    /// Hanging indent for continuation rows, in each form. Zero unless this is
    /// a list item and `layout.hanging_indent` is on — and the two differ,
    /// because a concealed `- [ ] ` is narrower than the revealed one.
    /// Capped as the wrapper caps it, and measured from where the first row
    /// starts: a raw row the stable gutter starts inside the measure has its
    /// inset added here, and one it starts in the margin is offset by
    /// `frame::hang_x`.
    hang_raw: u16,
    hang_concealed: u16,
    /// What this line draws instead of itself when it is a whole-line `![[…]]`
    /// and preview is on. Captured when the line is parsed, so the target is
    /// read once per edit rather than once per frame.
    pub embed: Option<Expansion>,
    embed_diagrams: Vec<Diagram>,
    /// The serial of the build that made this entry: unique for the cache's
    /// lifetime, so a changed serial means a rebuilt line. A display block's
    /// layout is keyed by its lines' serials.
    id: u64,
    /// On the opening line of a closed display block: the block laid out, as
    /// last computed. Kept while the block is shown raw, so leaving it costs
    /// nothing when it did not change.
    math: Option<MathLayout>,
    /// How a long line is drawn when no overlay is on it, kept for the next
    /// frame (`frame::display_line_of`).
    pub(crate) shown: crate::render::frame::ShownMemo,
}

/// A display math block laid out over several rows (`render::math::layout_with_origins`).
pub struct MathLayout {
    /// The serials of the block's lines after the opening one, when it was
    /// laid out. A different list (an edited line, a line added or removed)
    /// means the layout is stale.
    key: Vec<u64>,
    /// The rows, all one width; `None` when the block did not fit or did not
    /// parse, and keeps its per-line form.
    rows: Option<Vec<String>>,
    /// Source line offsets from the opener, in drawing order.
    origins: Vec<usize>,
    /// Cells from the left of the measure to the box: the opening line's
    /// indentation, then half of what the box leaves of the rest.
    pad: usize,
}

impl LineEntry {
    /// The wrap ranges for whichever form this line takes.
    fn wrap(&self, concealed: bool) -> &[(usize, usize)] {
        if concealed {
            &self.wrap_concealed
        } else {
            &self.wrap_raw
        }
    }

    /// The hanging indent for whichever form this line takes.
    fn hang(&self, concealed: bool) -> u16 {
        if concealed {
            self.hang_concealed
        } else {
            self.hang_raw
        }
    }

    /// True when the entry still describes `line` of `buffer`, compared without
    /// allocating a `String` per line.
    fn matches(&self, buffer: &Buffer, line: usize, block: &BlockKind, tex: TexCont) -> bool {
        if &self.block != block || self.tex != tex {
            return false;
        }
        let slice = buffer.rope.line(line);
        let n = slice.len_chars();
        let n = n - usize::from(n > 0 && slice.char(n - 1) == '\n');
        // Compare the SLICE against the string, not char against char. Same
        // answer, but ropey walks whole chunks where the char iterators walked
        // one scalar at a time — and this runs for every line of the document
        // on every edit, which is what makes the constant worth caring about.
        slice.slice(..n) == self.source.as_str()
    }
}

/// Everything outside a line's own text that changes how it parses. Compared
/// per sync; a mismatch drops the whole cache.
#[derive(Clone, PartialEq)]
struct StyleKey {
    theme: Theme,
    markdown: MarkdownConfig,
    glyphs: GlyphConfig,
    tab_width: usize,
    syntax: Syntax,
    /// Changing `:embed` changes what every `![[…]]` line draws, so it
    /// invalidates the parse the same way a theme change does.
    embed_mode: crate::transclude::Mode,
    /// A list item's hanging indent is measured INTO the entry, so turning the
    /// setting off has to re-measure it. Missing from this key until
    /// 2026-08-20, and `matches()` could never have caught it — that compares
    /// the source text and the block kind, and neither of them moves when a
    /// layout setting does.
    hanging_indent: bool,
    stable_gutter: bool,
    /// An embed's rows are wrapped on its lines as drawn, concealed or not.
    conceal: bool,
    /// Reaches an embed's expansion: the search root, the depth cap, the
    /// heading offset and the border are all read while the line is parsed.
    transclude: crate::config::schema::TranscludeConfig,
}

impl StyleKey {
    /// Compare against the app WITHOUT cloning — this runs every sync, while
    /// `of` only runs on the rare frame where something actually changed.
    fn matches(&self, app: &App, doc: &BufferState) -> bool {
        self.theme == app.theme
            && self.markdown == app.config.markdown
            && self.glyphs == app.config.glyphs
            && self.tab_width == app.config.editor.tab_width
            && self.syntax == doc.buffer.syntax
            && self.embed_mode == app.embed_mode
            && self.hanging_indent == app.config.layout.hanging_indent
            && self.stable_gutter == (app.config.layout.stable_gutter && app.config.layout.conceal)
            && self.conceal == app.config.layout.conceal
            && self.transclude == app.config.transclude
    }

    fn of(app: &App, doc: &BufferState) -> Self {
        StyleKey {
            theme: app.theme.clone(),
            markdown: app.config.markdown.clone(),
            glyphs: app.config.glyphs.clone(),
            tab_width: app.config.editor.tab_width,
            syntax: doc.buffer.syntax,
            embed_mode: app.embed_mode,
            hanging_indent: app.config.layout.hanging_indent,
            stable_gutter: app.config.layout.stable_gutter && app.config.layout.conceal,
            conceal: app.config.layout.conceal,
            transclude: app.config.transclude.clone(),
        }
    }
}

#[derive(Default)]
pub struct RenderCache {
    /// Total heap bytes charged by kept display forms in this document.
    pub(crate) shown_bytes: std::rc::Rc<std::cell::Cell<usize>>,
    /// Boxed so the splice that follows a line-count change moves pointers,
    /// not whole entries, along the rest of the document.
    entries: Vec<Option<Box<LineEntry>>>,
    /// The text `entries` were last brought in step with: what the next
    /// revision is compared against to find the lines it touched.
    seen: Option<ropey::Rope>,
    key: Option<StyleKey>,
    measure: u16,
    revision: u64,
    /// Whether each line took its concealed form in the current row index.
    concealed: Vec<bool>,
    /// Whether concealment is on at all this frame (`layout.conceal`, in a
    /// file that draws math: [`Syntax::draws_math`]).
    conceal_on: bool,
    /// First visual row of each line, plus a final total-rows sentinel. Always
    /// `entries.len() + 1` long after a sync.
    row_starts: Vec<usize>,
    /// The lines that take no rows in the current row index
    /// (`render::hidden`): the closed folds of the pane it was built for, and
    /// the laid-out display blocks.
    hidden: Hidden,
    /// The lines that pane's closed folds hide, alone: what a fold's label
    /// and relative line numbers count, as `j` does.
    folded: Hidden,
    /// The display blocks drawn laid out in the current row index, whole and
    /// top to bottom.
    laid_out: Vec<std::ops::Range<usize>>,
    diagrams: BTreeMap<usize, DiagramLayout>,
    pictures: BTreeMap<usize, (Picture, u16)>,
    /// The embeds holding Mermaid fences drawn in this index, by line: the
    /// expansion when a diagram or a status changed it, and where each
    /// fence's rows are in what it draws.
    diagram_embeds: BTreeMap<usize, Arc<EmbedPreview>>,
    /// The lines of the embeds holding Mermaid fences drawn in this index.
    embed_openers: Vec<usize>,
    diagram_status: BTreeMap<usize, &'static str>,
    /// What `index_mermaid` found for each fence, by its opening line's
    /// serial, kept while its lines' serials are the same.
    fences: HashMap<u64, FenceMemo>,
    /// The same for each embed holding a fence, by the embed line's serial.
    embed_previews: HashMap<u64, EmbedMemo>,
    /// Recent outcome keys, bounded by the number of panes. The index pass
    /// at which a key was added identifies its cached outcomes.
    outcome_keys: VecDeque<(OutcomeKey, u64)>,
    /// Display blocks laid out since startup. Instrumentation, like `builds`:
    /// it grows when a block changes, not with frames or cursor moves.
    layouts: u64,
    /// The buffer revision at which every entry was last verified against its
    /// line. `None` means the entries and the document may have diverged, which
    /// is the only state that has to pay for the verification walk.
    verified: Option<u64>,
    /// The [`BlockCache::generation`](crate::render::markdown::block::BlockCache::generation)
    /// the entries were last brought in step with. It moves with the
    /// revision on an edit, but also without it when the classification is
    /// replaced whole (`App::open_unnamed`), and then no other sign says so.
    blocks_seen: u64,
    /// `App::disk_epoch` when the embed lines were last expanded. Their
    /// expansion reads the notes they name from disk, so it goes stale without
    /// the line itself changing.
    disk_epoch: u64,
    /// Lines parsed since startup. Instrumentation: the whole point of this
    /// type is that this number grows with EDITS, not with frames or lines.
    builds: u64,
    /// Verification walks since startup — rule 1 above says this grows with
    /// EDITS, not with frames, and the instrumentation is here so a test can
    /// hold it to that.
    verifications: u64,
    /// What the row index was last built from (see `IndexKey`).
    indexed: Option<IndexKey>,
    /// Row indexes built since startup. Instrumentation, like `builds`: it
    /// grows when what the index is built from changes, not with every sync.
    indexes: u64,
}

#[derive(Clone)]
struct DiagramLayout {
    rows: Arc<[String]>,
    pad: usize,
}

/// A fence's body and what it draws, kept between row indexes.
struct FenceMemo {
    /// The serials of the fence's lines, opener first: the body is the same
    /// while they are.
    serials: Vec<u64>,
    /// The body as the renderer is given it: `None` when it is too large.
    body: Option<Arc<str>>,
    outcomes: BTreeMap<u64, FenceOutcome>,
    /// The index that last drew the fence: one gone from the text is let go.
    seen: u64,
}

enum FenceOutcome {
    /// Nothing yet, or no renderer answer: the source as it is.
    Source,
    /// A status row over the source.
    Status(&'static str),
    Diagram(DiagramLayout),
    Picture { picture: Picture, pad: u16 },
}

/// An embed's Mermaid previews, kept between row indexes like a fence's.
struct EmbedMemo {
    seen: u64,
    previews: BTreeMap<u64, Arc<EmbedPreview>>,
}

/// What an embed holding Mermaid fences draws: `expansion` in place of its
/// own when a fence's rows changed, and the rows each fence takes in it.
struct EmbedPreview {
    expansion: Option<Expansion>,
    ranges: Vec<std::ops::Range<usize>>,
}

/// Everything a fence's outcome depends on besides its body.
#[derive(Clone, PartialEq)]
struct OutcomeKey {
    /// `App::mermaid_revision`: moves with every result the renderer has.
    revision: u64,
    measure: u16,
    picture_rows: u16,
    graphics: bool,
    bordered: bool,
    tab: usize,
    executable: String,
}

/// What a fence with `body` draws, from the renderer's cached results:
/// `indent` is its opener's, in cells.
fn fence_outcome(
    renderer: &crate::render::diagrams::Diagrams,
    key: &OutcomeKey,
    body: Option<&str>,
    indent: u16,
) -> FenceOutcome {
    let Some(body) = body else { return FenceOutcome::Status("Mermaid source is too large") };
    let room = key.measure.saturating_sub(indent);
    let executable = &key.executable;
    if key.graphics {
        if let Some(PicturePreview::Ready(bytes)) = renderer.cached_png(executable, body) {
            if let Some(picture) = crate::image::mermaid_picture(bytes, room, key.picture_rows) {
                let pad = indent + (room - picture.cols) / 2;
                return FenceOutcome::Picture { picture, pad };
            }
        }
    }
    match renderer.cached(executable, body) {
        None | Some(Preview::Pending) => FenceOutcome::Source,
        Some(Preview::Failed(error)) => FenceOutcome::Status(error.message()),
        Some(Preview::Ready(rows)) => {
            let width = rows.iter().map(|row| crate::render::mermaid::row_width(row)).max().unwrap_or(0);
            if width == 0 {
                return FenceOutcome::Status("Mermaid diagram does not fit");
            }
            let pad = usize::from(indent.min(key.measure.saturating_sub(1)))
                + usize::from(room).saturating_sub(width) / 2;
            FenceOutcome::Diagram(DiagramLayout { rows, pad })
        }
    }
}

/// Everything the row index is a function of, besides the entries, which
/// `builds` stands for: a sync that finds these unchanged keeps the index
/// it has. Several panes on one document share the cache and each sync
/// brings it to its own; this is what lets a key's motion reuse the index
/// the frame left for the focused pane, rather than walk every line again.
#[derive(Clone, Debug, PartialEq)]
struct IndexKey {
    pane: PaneId,
    measure: u16,
    lines: usize,
    revision: u64,
    /// Bumped by every entry built, so by every change to one.
    builds: u64,
    /// The block kinds' generation: what is a display block, and line
    /// spacing. Every rebuild or rescan of them takes a new one.
    blocks: u64,
    current: bool,
    active: ActiveSet,
    conceal: bool,
    spacing: u16,
    mermaid_revision: u64,
    mermaid_graphics: bool,
    preview_size: Size,
    folded: Hidden,
}

impl RenderCache {
    /// Bring the cache in line with the buffer and rebuild the row index.
    /// Everything else on this type reads what this leaves behind.
    /// Sync against the CURRENT document, as the focused pane shows it. Panes
    /// showing another one call `sync_doc` directly.
    pub fn sync(&mut self, app: &App, measure: u16) {
        let doc = &app.docs[app.current()];
        // View motions use the focused pane's geometry from the last frame.
        let preview_size = self.indexed.as_ref().map_or(Size::new(measure, 0), |key| {
            let width = if key.measure == measure { key.preview_size.width } else { measure };
            Size::new(width, key.preview_size.height)
        });
        self.sync_doc(app, doc, app.focus_pane, measure, preview_size);
    }

    /// Bring the cache in step with `doc` at `measure`, with the row index as
    /// `pane` shows it: its folds are its own (vim's are per window).
    ///
    /// `doc` is passed rather than read off `app` because a pane may be showing
    /// a document that is not the current one — and then nothing in it is
    /// "active", so every line conceals.
    ///
    /// The parse is shared by every pane on the document; only the row index
    /// is per pane, and it is rebuilt on every sync anyway (integer work), so
    /// a second pane folding differently costs nothing extra.
    pub fn sync_doc(&mut self, app: &App, doc: &BufferState, pane: PaneId, measure: u16, preview_size: Size) {
        let n = doc.buffer.line_count();

        if !self.key.as_ref().is_some_and(|k| k.matches(app, doc)) {
            self.entries.clear();
            self.verified = None;
            self.key = Some(StyleKey::of(app, doc));
        }
        if self.measure != measure {
            // The measure reaches concealment itself — a fence delimiter hides
            // behind a rule as wide as the text — so a resize invalidates the
            // parse, not just the wrap. Resizes are rare; this keeps one rule.
            self.entries.clear();
            self.verified = None;
            self.measure = measure;
        }

        if self.disk_epoch != app.disk_epoch {
            // Only the `![[…]]` lines read the disk, so only they re-parse.
            // That includes an embed showing "no note called …": the note may
            // exist now.
            for entry in &mut self.entries {
                if entry.as_ref().is_some_and(|e| e.embed.is_some()) {
                    *entry = None;
                }
            }
            self.verified = None;
            self.disk_epoch = app.disk_epoch;
        }

        // Lines whose text may differ from what their entry was built from.
        // At an unchanged revision there are none, unless the buffer itself
        // was swapped for one at the same revision (piped text replacing the
        // blank buffer starts at 0 too, and so does a second pipe): then all
        // of them. The line count says so when it changed.
        let mut suspect = 0..0;
        if self.revision != doc.buffer.revision {
            suspect = self.splice(doc);
            self.revision = doc.buffer.revision;
            self.verified = None;
        } else if self.entries.len() != n {
            suspect = 0..n;
            self.seen = None;
        } else if self.blocks_seen != doc.blocks.generation {
            // The block kinds moved without the revision: the walk below
            // checks every entry's kind again. The text moved too only if the
            // buffer was swapped, and a swapped-in rope shares no chunk with
            // the one the entries were built from; a reclassification of the
            // same text (kinds caught up after a sync that ran ahead of them)
            // keeps it, and costs no text comparison.
            if !self.seen.as_ref().is_some_and(|old| shares_chunks(old, &doc.buffer.rope)) {
                suspect = 0..n;
                self.seen = None;
            }
            self.verified = None;
        }
        self.blocks_seen = doc.blocks.generation;

        // RULE 1, and it is worth stating why it is safe rather than only that
        // it is fast. An entry is a function of the line's text, its block kind,
        // the style key and the measure. The last two have just been checked;
        // the block kinds are rebuilt only when the buffer revision moves
        // (`App::refresh_blocks` returns early otherwise), and so is the text.
        // So at an unchanged revision there is nothing left that could have
        // moved, and the walk below can only confirm what it already knows.
        //
        // This matters more than it looks: without it, a cursor key on a 512 KB
        // document compared every character of every line off the rope before
        // drawing a single row — ~100 ms of work to move one line.
        let stale = self.verified != Some(doc.buffer.revision) || self.entries.len() != n;

        self.entries.resize_with(n, || None);
        if stale {
            // `BlockKind` is cloned only where it is kept. Cloning it per line
            // to compare it allocated a String for every fence line in the
            // document, on every frame.
            static PARAGRAPH: BlockKind = BlockKind::Paragraph;
            let is_tex = doc.buffer.syntax == Syntax::Tex;
            for line in 0..n {
                let block = doc.blocks.kinds.get(line).unwrap_or(&PARAGRAPH);
                let tex = if is_tex { tex_cont(doc, line) } else { TexCont::None };
                // Outside the suspect lines only the block kind (or a TeX
                // line's entering state) can have moved: an opened fence or
                // verbatim environment restyles everything below it.
                let valid = self.entries[line].as_ref().is_some_and(|e| {
                    if suspect.contains(&line) {
                        e.matches(&doc.buffer, line, block, tex)
                    } else {
                        // Not read at all outside TeX: this walk is every
                        // line of the document, on every edit.
                        &e.block == block && (!is_tex || e.tex == tex)
                    }
                });
                if !valid {
                    self.builds += 1;
                    let mut entry = build(app, doc, line, block.clone(), tex, measure);
                    entry.id = self.builds;
                    self.entries[line] = Some(Box::new(entry));
                }
            }
            self.verified = Some(doc.buffer.revision);
            self.verifications += 1;
        }
        // Taken by the splice whenever the revision moves, so it is put back
        // here, as the text the entries now match.
        if self.seen.is_none() {
            self.seen = Some(doc.buffer.rope.clone());
        }

        let mermaid_graphics = graphics_enabled(app);
        let key = IndexKey {
            pane,
            measure,
            lines: n,
            revision: doc.buffer.revision,
            builds: self.builds,
            blocks: doc.blocks.generation,
            current: std::ptr::eq(doc, &app.docs[app.current()]),
            active: app.active.clone(),
            conceal: app.config.layout.conceal,
            spacing: app.config.layout.line_spacing,
            mermaid_revision: app.mermaid_revision,
            mermaid_graphics,
            preview_size: Size::new(preview_size.width, if mermaid_graphics { preview_size.height } else { 0 }),
            folded: hidden::of(doc.folds_in(pane), &[]),
        };
        if self.indexed.as_ref() != Some(&key) {
            self.index(app, doc, pane, n, key.preview_size);
            self.indexed = Some(key);
        }
    }

    /// Find the lines an edit touched by comparing the buffer with the text
    /// the entries were built from, move the entries below them to follow the
    /// edit's line shift, and return the touched lines (in the new numbering):
    /// the only ones whose text has to be verified. Without a text to compare
    /// against, every line is suspect.
    fn splice(&mut self, doc: &BufferState) -> std::ops::Range<usize> {
        let new = &doc.buffer.rope;
        let n = new.len_lines();
        let old = match self.seen.take() {
            // Text replaced whole (a reload) shares no chunks: every line is
            // verified, which is quicker than finding that out byte by byte.
            Some(old) if old.len_lines() == self.entries.len() && shares_chunks(&old, new) => old,
            _ => return 0..n,
        };
        let (head, tail) = shared_ends(&old, new);
        // Lines before the one holding `head` are in the shared start. Lines
        // after the one holding the shared end's first byte begin after a
        // newline inside it, so they are the shared end's own lines, the same
        // number of them in both texts.
        let first = new.byte_to_line(head);
        let old_end = old.byte_to_line(old.len_bytes() - tail) + 1;
        let new_end = new.byte_to_line(new.len_bytes() - tail) + 1;
        // Lines are added or removed at the top of the touched span; whatever
        // that guesses wrong inside it, verification catches.
        let (was, is) = (old_end - first, new_end - first);
        if is > was {
            self.entries
                .splice(first..first, std::iter::repeat_with(|| None).take(is - was));
        } else {
            self.entries.drain(first..first + (was - is));
        }
        first..new_end
    }

    /// Rebuild the line → first-row index for this frame's active set. Integer
    /// work only, so a cursor move that re-reveals a line costs O(lines) adds
    /// rather than a re-parse.
    fn index(&mut self, app: &App, doc: &BufferState, pane: PaneId, n: usize, preview_size: Size) {
        let conceal_on = app.config.layout.conceal && doc.buffer.syntax.draws_math();
        let spacing = app.config.layout.line_spacing.min(crate::render::layout::MAX_LINE_SPACING) as usize;
        // Only the document under the cursor has an active (raw) line. A pane
        // showing another one conceals throughout — there is no cursor in it to
        // reveal anything.
        let current = std::ptr::eq(doc, &app.docs[app.current()]);
        self.indexes += 1;
        self.conceal_on = conceal_on;
        self.concealed.clear();
        self.concealed.reserve(n);
        self.row_starts.clear();
        self.row_starts.reserve(n + 1);

        // A closed display block is laid out unless it is shown raw: the
        // active set touches it (and then holds all of it, `App::active_set`),
        // or a closed fold hides any of it, which folds it as text. Only on
        // kinds built for this text: kinds left over from another revision
        // (a document changed before `App::refresh_blocks` reached it) could
        // name a block that is no longer closed, and hide its lines.
        let folds = doc.folds_in(pane);
        self.folded = hidden::of(folds, &[]);
        self.laid_out.clear();
        self.diagrams.clear();
        self.pictures.clear();
        self.diagram_embeds.clear();
        self.embed_openers.clear();
        self.diagram_status.clear();
        if conceal_on && doc.blocks.revision == doc.buffer.revision {
            let tex = doc.buffer.syntax == Syntax::Tex;
            for b in hidden::math_blocks(&doc.blocks).iter().cloned() {
                let active = current && app.active.start < b.end && app.active.end >= b.start;
                if !active && self.folded.count_in(b.clone()) == 0 && self.lay_out(app, b.clone(), tex) {
                    self.laid_out.push(b);
                }
            }
            self.index_mermaid(app, doc, current, preview_size);
            self.laid_out.sort_unstable_by_key(|b| b.start);
        } else if !conceal_on {
            // No diagram is drawn with concealment off: the fences' memos
            // would only keep deleted fences' bodies alive until it is on.
            self.fences.clear();
            self.embed_previews.clear();
        }
        self.hidden = hidden::of(folds, &self.laid_out);
        let ranges = self.hidden.ranges();
        // The next run of hidden lines at or below `line`, and the next
        // laid-out block, walked alongside rather than searched per line.
        let mut next = 0usize;
        let mut next_block = 0usize;
        let mut rows = 0usize;
        for line in 0..n {
            let concealed = conceal_on && !(current && app.active.contains(line));
            self.concealed.push(concealed);
            self.row_starts.push(rows);
            while next < ranges.len() && ranges[next].end <= line {
                next += 1;
            }
            let run = ranges.get(next);
            if run.is_some_and(|r| r.start <= line) {
                // Zero rows: the lines a closed fold stands for.
                continue;
            }
            // An embed expands only when it is NOT the active line — the
            // active-line rule, applied to embeds exactly as to `**bold**`.
            // That is also what keeps the cursor from ever being inside one.
            while self.laid_out.get(next_block).is_some_and(|b| b.start < line) {
                next_block += 1;
            }
            let entry = self.entries[line].as_deref();
            rows += match self.laid_out.get(next_block).filter(|b| b.start == line) {
                Some(_) => self.display_len(line).unwrap_or(1),
                None => self.content_rows(line, entry, concealed),
            };
            rows += usize::from(self.diagram_status.contains_key(&line));
            // Spacing goes between a line and the next one SHOWN, so before
            // a hidden run it is the spacing the run's last line would take.
            let last = match run {
                Some(r) if r.start == line + 1 => r.end - 1,
                _ => line,
            };
            rows += spacer_rows(spacing, doc, last, n);
        }
        self.row_starts.push(rows);
    }

    /// Find what each closed Mermaid fence and each embed holding one draws
    /// in this index: a diagram, a picture, a status row over its source, or
    /// its source alone. Per fence the answer is kept (`fences`,
    /// `embed_previews`) while its lines and the renderer's results are the
    /// same, so a cursor move costs a comparison of line serials per fence,
    /// not a copy of every body.
    fn index_mermaid(&mut self, app: &App, doc: &BufferState, current: bool, preview_size: Size) {
        let Some(executable) = app.config.markdown.mermaid_renderer.as_deref().filter(|s| !s.is_empty()) else {
            self.fences.clear();
            self.embed_previews.clear();
            return;
        };
        let renderer = app.mermaid.borrow();
        let tab = app.config.editor.tab_width;
        let graphics = graphics_enabled(app);
        let bordered = app.config.transclude.border && app.embed_mode.framed();
        let key = OutcomeKey {
            revision: app.mermaid_revision,
            measure: preview_size.width,
            picture_rows: preview_size.height,
            graphics,
            bordered,
            tab,
            executable: executable.to_string(),
        };
        let pass = self.indexes;
        let epoch = if let Some(i) = self.outcome_keys.iter().position(|(cached, _)| cached == &key) {
            let entry = self.outcome_keys.remove(i).unwrap();
            let epoch = entry.1;
            self.outcome_keys.push_back(entry);
            epoch
        } else {
            self.outcome_keys.push_back((key.clone(), pass));
            pass
        };
        let pane_count = app.layout.count();
        while self.outcome_keys.len() > pane_count {
            self.outcome_keys.pop_front();
        }
        let valid = |epoch: &u64| self.outcome_keys.iter().any(|(_, cached)| cached == epoch);
        for block in hidden::mermaid_blocks(&doc.blocks) {
            if (current && app.active.start < block.end && app.active.end >= block.start)
                || self.folded.count_in(block.clone()) != 0
            {
                continue;
            }
            let serial = |e: &Option<Box<LineEntry>>| e.as_ref().map_or(0, |e| e.id);
            let lines = &self.entries[block.clone()];
            let Some(opener) = lines[0].as_deref() else { continue };
            let memo = self.fences.entry(opener.id).or_insert_with(|| FenceMemo {
                serials: Vec::new(),
                body: None,
                outcomes: BTreeMap::new(),
                seen: 0,
            });
            if !memo.serials.iter().copied().eq(lines.iter().map(serial)) {
                memo.serials = lines.iter().map(serial).collect();
                memo.body = diagram_body(doc, block).map(Arc::from);
                memo.outcomes.clear();
            }
            memo.seen = pass;
            memo.outcomes.retain(|epoch, _| valid(epoch));
            let outcome = memo.outcomes.entry(epoch).or_insert_with(|| {
                let source = &opener.source;
                let prefix = source.len() - source.trim_start_matches([' ', '\t']).len();
                let indent = text_width(&source[..prefix], tab);
                fence_outcome(&renderer, &key, memo.body.as_deref(), indent)
            });
            match outcome {
                FenceOutcome::Source => {}
                FenceOutcome::Status(message) => {
                    self.diagram_status.insert(block.start, message);
                }
                FenceOutcome::Diagram(layout) => {
                    self.diagrams.insert(block.start, layout.clone());
                    self.laid_out.push(block.clone());
                }
                FenceOutcome::Picture { picture, pad } => {
                    self.pictures.insert(block.start, (picture.clone(), *pad));
                    self.laid_out.push(block.clone());
                }
            }
        }
        self.fences.retain(|_, memo| memo.seen == pass);
        for (line, entry) in self.entries.iter().enumerate() {
            let Some(entry) = entry.as_ref().filter(|entry| !entry.embed_diagrams.is_empty()) else {
                continue;
            };
            if (current && app.active.contains(line)) || self.folded.run(line).is_some() {
                continue;
            }
            let Some(base) = entry.embed.as_ref() else { continue };
            self.embed_openers.push(line);
            let memo = self.embed_previews.entry(entry.id).or_insert_with(|| EmbedMemo {
                seen: 0,
                previews: BTreeMap::new(),
            });
            memo.seen = pass;
            memo.previews.retain(|epoch, _| valid(epoch));
            let preview = memo.previews.entry(epoch).or_insert_with(|| {
                let (expansion, ranges) = preview::mermaid_expansion(
                    base,
                    &entry.embed_diagrams,
                    &renderer,
                    executable,
                    preview_size.width,
                    preview_size.height,
                    bordered,
                    graphics,
                    tab,
                );
                Arc::new(EmbedPreview { expansion, ranges })
            });
            self.diagram_embeds.insert(line, Arc::clone(preview));
        }
        self.embed_previews.retain(|_, memo| memo.seen == pass);
    }

    /// Start work for the source fences whose rows meet `rows`, the rows
    /// about to be drawn: the document's own, and those in the embeds drawn
    /// there, by the rows each fence takes in its embed. At most `limit`
    /// fences are asked for, from the top, answered or not: asking keeps an
    /// answer in the renderer's cache, so as long as every pane's `limit`s
    /// add up to no more than it holds, no result evicts another fence still
    /// on screen, which the next frame would ask for again, without end. The
    /// fences past the limit stay as source. Says whether any is pending.
    pub fn request_mermaid(
        &self,
        app: &App,
        doc: &BufferState,
        rows: std::ops::Range<usize>,
        mut limit: usize,
    ) -> bool {
        let Some(executable) = app.config.markdown.mermaid_renderer.as_deref() else { return false };
        if !self.conceal_on || doc.blocks.revision != doc.buffer.revision || rows.is_empty() {
            return false;
        }
        let first = self.row_starts.partition_point(|&row| row <= rows.start).saturating_sub(1);
        let blocks = hidden::mermaid_blocks(&doc.blocks);
        let start = blocks.partition_point(|block| block.end <= first);
        let current = std::ptr::eq(doc, &app.docs[app.current()]);
        let mut renderer = app.mermaid.borrow_mut();
        let mut pending = false;
        let graphics = graphics_enabled(app);
        let mut request = |body: &str, limit: &mut usize| {
            let mut waiting = renderer.request(executable, body) == Preview::Pending;
            if graphics {
                waiting |= renderer.request_png(executable, body) == PicturePreview::Pending;
            }
            pending |= waiting;
            *limit -= 1;
        };
        for block in &blocks[start..] {
            if limit == 0 || self.row_starts[block.start] >= rows.end {
                break;
            }
            if (current && app.active.start < block.end && app.active.end >= block.start)
                || self.folded.count_in(block.clone()) != 0
            {
                continue;
            }
            let memo = self.entry(block.start).and_then(|e| self.fences.get(&e.id));
            match memo {
                Some(memo) => {
                    if let Some(body) = memo.body.as_deref() {
                        request(body, &mut limit);
                    }
                }
                None => {
                    if let Some(body) = diagram_body(doc, block) {
                        request(&body, &mut limit);
                    }
                }
            }
        }
        let start = self.embed_openers.partition_point(|&line| self.row_starts[line + 1] <= rows.start);
        for &line in &self.embed_openers[start..] {
            let base = self.row_starts[line];
            if limit == 0 || base >= rows.end {
                break;
            }
            let entry = self.entry(line).expect("indexed embed");
            let shown = self.diagram_embeds.get(&line).map(|p| p.ranges.as_slice()).unwrap_or_default();
            for (i, diagram) in entry.embed_diagrams.iter().enumerate() {
                let span = shown.get(i).cloned().unwrap_or_else(|| diagram.rows());
                if limit == 0 || base + span.start >= rows.end {
                    break;
                }
                if base + span.end > rows.start {
                    request(&diagram.source, &mut limit);
                }
            }
        }
        pending
    }

    /// Lay out the closed display block `b` if its layout is missing or
    /// stale, and say whether it fits. See the module doc for the key.
    ///
    /// `tex` says the block is a TeX buffer's ([`tex_display_source`]); a TeX
    /// block whose source does not read as one block lays out to nothing.
    fn lay_out(&mut self, app: &App, b: std::ops::Range<usize>, tex: bool) -> bool {
        let serial = |e: &Option<Box<LineEntry>>| e.as_ref().map_or(0, |e| e.id);
        let rest = &self.entries[b.start + 1..b.end];
        let Some(opener) = self.entries[b.start].as_deref() else { return false };
        if let Some(m) = &opener.math {
            if m.key.iter().copied().eq(rest.iter().map(serial)) {
                return m.rows.is_some();
            }
        }
        let tab = app.config.editor.tab_width;
        let lines: Vec<&str> = self.entries[b.clone()]
            .iter()
            .map(|e| e.as_ref().map_or("", |e| e.source.as_str()))
            .collect();
        let source = if tex { tex_display_source(&lines) } else { Some(math_source(&lines)) };
        let ws: String = opener.source.chars().take_while(|c| *c == ' ' || *c == '\t').collect();
        let indent = usize::from(text_width(&ws, tab));
        let room = usize::from(self.measure).saturating_sub(indent);
        let layout = source.and_then(|source| {
            let (rows, offsets) = crate::render::math::layout_with_origins(&source.text, room)?;
            let origins = offsets.into_iter().map(|offset| source.line_at(offset)).collect();
            Some((rows, origins))
        });
        let (rows, origins) = match layout {
            Some((rows, origins)) => (Some(rows), origins),
            None => (None, Vec::new()),
        };
        let pad = rows.as_ref().map_or(0, |r| {
            let w = usize::from(text_width(&r[0], tab));
            indent + room.saturating_sub(w) / 2
        });
        let key = rest.iter().map(serial).collect();
        let fits = rows.is_some();
        if let Some(e) = self.entries[b.start].as_deref_mut() {
            e.math = Some(MathLayout { key, rows, origins, pad });
        }
        self.layouts += 1;
        fits
    }

    /// The lines that take no rows in the current row index.
    #[cfg(test)]
    pub fn hidden(&self) -> &Hidden {
        &self.hidden
    }

    /// The lines the pane's closed folds hide, without the laid-out display
    /// blocks: what a fold's label and relative line numbers count.
    pub fn folded(&self) -> &Hidden {
        &self.folded
    }

    /// The layout `line` draws instead of itself this frame, when it opens a
    /// laid-out display block.
    fn laid_out_rows(&self, line: usize) -> Option<&[String]> {
        self.laid_out.binary_search_by_key(&line, |b| b.start).ok()?;
        self.display_rows(line)
    }

    fn display_rows(&self, line: usize) -> Option<&[String]> {
        if let Some(diagram) = self.diagrams.get(&line) {
            return Some(&diagram.rows);
        }
        layout_rows(self.entry(line))
    }

    /// Row `index` of the layout `line` draws, and the cells to its left
    /// within the measure.
    pub fn display_row(&self, line: usize, index: usize) -> Option<(usize, &str)> {
        let row = self.laid_out_rows(line)?.get(index)?;
        let pad = match self.diagrams.get(&line) {
            Some(diagram) => diagram.pad,
            None => self.entry(line)?.math.as_ref()?.pad,
        };
        Some((pad, row.as_str()))
    }

    /// The source line the drawn row `index` of `line` came from: for laid-out
    /// math, the line of the TeX that drew the row (its first atom's); for
    /// an embed, its `![[…]]` line; for a Mermaid diagram, text or picture,
    /// the fence's opening line, as its rows do not map to its lines.
    pub(crate) fn drawn_source_line(&self, line: usize, index: usize) -> usize {
        if self.laid_out.binary_search_by_key(&line, |b| b.start).is_err()
            || self.pictures.contains_key(&line)
            || self.diagrams.contains_key(&line)
        {
            return line;
        }
        line + self.entry(line).and_then(|entry| entry.math.as_ref())
            .and_then(|math| math.origins.get(index)).copied().unwrap_or(0)
    }

    #[cfg(test)]
    pub fn math_row(&self, line: usize, index: usize) -> Option<(usize, &str)> {
        self.display_row(line, index)
    }

    pub fn diagram_status(&self, line: usize) -> Option<&'static str> {
        self.diagram_status.get(&line).copied()
    }

    pub fn mermaid_picture(&self, line: usize) -> Option<&Picture> {
        self.pictures.get(&line).map(|(picture, _)| picture)
    }

    /// The picture and its inset from the left of the text column.
    pub fn mermaid_picture_box(&self, line: usize) -> Option<(&Picture, u16)> {
        self.pictures.get(&line).map(|(picture, pad)| (picture, *pad))
    }

    pub fn is_mermaid_diagram(&self, line: usize) -> bool {
        self.diagrams.contains_key(&line)
    }

    pub fn embed(&self, line: usize) -> Option<&Expansion> {
        match self.diagram_embeds.get(&line).and_then(|p| p.expansion.as_ref()) {
            Some(expansion) => Some(expansion),
            None => self.entry(line)?.embed.as_ref(),
        }
    }

    fn display_len(&self, line: usize) -> Option<usize> {
        if let Some(picture) = self.mermaid_picture(line) {
            return Some(usize::from(picture.rows));
        }
        self.display_rows(line).map(<[String]>::len)
    }

    fn content_rows(&self, line: usize, entry: Option<&LineEntry>, concealed: bool) -> usize {
        if concealed {
            if let Some(embed) = self.embed(line) {
                return embed.len();
            }
        }
        entry.map_or(1, |entry| entry.wrap(concealed).len())
    }

    /// How many rows `line`'s own content takes this frame.
    fn own_rows(&self, line: usize) -> usize {
        if self.laid_out.binary_search_by_key(&line, |block| block.start).is_ok() {
            if let Some(len) = self.display_len(line) {
                return len;
            }
        }
        self.content_rows(line, self.entry(line), self.is_concealed(line))
    }

    /// Lines parsed since startup.
    #[cfg(test)]
    pub fn builds(&self) -> u64 {
        self.builds
    }

    /// The measure the cache was last synced at.
    #[cfg(test)]
    pub fn measure(&self) -> u16 {
        self.measure
    }

    /// The preview geometry used by the current row index.
    #[cfg(test)]
    pub fn preview_size(&self) -> Size {
        self.indexed.as_ref().map_or(Size::new(self.measure, 0), |key| key.preview_size)
    }

    /// Row indexes built since startup.
    #[cfg(test)]
    pub fn indexes(&self) -> u64 {
        self.indexes
    }

    /// Display blocks laid out since startup.
    #[cfg(test)]
    pub fn layouts(&self) -> u64 {
        self.layouts
    }

    /// Total visual rows in the document, as currently revealed.
    pub fn total_rows(&self) -> usize {
        self.row_starts.last().copied().unwrap_or(0)
    }

    pub fn entry(&self, line: usize) -> Option<&LineEntry> {
        self.entries.get(line).and_then(|e| e.as_deref())
    }

    /// Whether concealment applies at all this frame. With it off there is no
    /// reveal, so nothing needs a gutter reserved for one.
    pub fn conceal_on(&self) -> bool {
        self.conceal_on
    }

    /// Whether `line` renders in its concealed form this frame.
    pub fn is_concealed(&self, line: usize) -> bool {
        self.concealed.get(line).copied().unwrap_or(false)
    }

    /// The visual row at global index `row` — a binary search over the line
    /// index, so drawing a viewport never walks the document.
    pub fn row(&self, row: usize) -> Option<VisualRow> {
        if row >= self.total_rows() {
            return None;
        }
        // `partition_point` gives the first line whose start row exceeds `row`;
        // the line we want is the one before it.
        let line = self.row_starts.partition_point(|&s| s <= row) - 1;
        let within = row - self.row_starts[line];
        let entry = self.entry(line)?;
        let concealed = self.is_concealed(line);
        // Line spacing's rows trail the line's own, so anything past its
        // content is air. It answers with the line it follows, which is what
        // makes a click in the gap land somewhere sensible.
        let own = self.own_rows(line);
        if within == own && self.diagram_status.contains_key(&line) {
            return Some(VisualRow {
                source: RowSource::Embedded { line, index: within },
                start_col: 0,
                end_col: 0,
                hanging: 0,
                editable: false,
            });
        }
        if within >= own {
            return Some(VisualRow {
                source: RowSource::Spacer(line),
                start_col: 0,
                end_col: 0,
                hanging: 0,
                editable: false,
            });
        }
        // A laid-out display block: its rows are not in the rope either, and
        // a click on one lands on the opening line, as on an embed.
        if self.laid_out.binary_search_by_key(&line, |block| block.start).is_ok() {
            return Some(VisualRow {
                source: RowSource::Embedded { line, index: within },
                start_col: 0,
                end_col: 0,
                hanging: 0,
                editable: false,
            });
        }
        if concealed {
            if let Some(x) = self.embed(line) {
                if within < x.len() {
                    return Some(VisualRow {
                        source: RowSource::Embedded { line, index: within },
                        start_col: 0,
                        end_col: 0,
                        hanging: 0,
                        editable: false,
                    });
                }
            }
        }
        let (start_col, end_col) = *entry.wrap(concealed).get(within)?;
        Some(VisualRow {
            source: RowSource::Buffer(line),
            start_col,
            end_col,
            // The first row carries the marker; only what follows hangs.
            hanging: if within == 0 { 0 } else { entry.hang(concealed) },
            editable: true,
        })
    }

    /// The first and last rows of `line`'s own text, line spacing left out:
    /// what `zt` puts at the top and `zb` at the bottom. A hidden line answers
    /// for the line shown in its place. A Mermaid fence's status row is its
    /// opener's.
    pub fn line_rows(&self, line: usize) -> (usize, usize) {
        let line = self.hidden.shown(line);
        let Some(&first) = self.row_starts.get(line) else { return (0, 0) };
        let rows = self.own_rows(line) + usize::from(self.diagram_status.contains_key(&line));
        (first, first + rows.saturating_sub(1))
    }

    /// Every row `line` takes, line spacing's included: none for a line
    /// hidden in a fold or a laid-out block, all of the block's for its
    /// opening line.
    pub fn line_span(&self, line: usize) -> std::ops::Range<usize> {
        match (self.row_starts.get(line), self.row_starts.get(line + 1)) {
            (Some(&a), Some(&b)) => a..b,
            _ => 0..0,
        }
    }

    /// Which visual row holds a source position, and the column offset within
    /// it. The offset indexes the DISPLAY text: the source on a line shown
    /// raw, the drawn text on a concealed one, where `col` is mapped into it
    /// first (`ConcealMap::display_index`).
    pub fn locate(&self, line: usize, col: usize) -> (usize, usize) {
        // A hidden line has no row: it is where the line shown for it is.
        // Only another pane's cursor can be on one.
        let (line, col) = match self.hidden.shown(line) {
            l if l != line => (l, 0),
            _ => (line, col),
        };
        let Some(entry) = self.entry(line) else {
            return (0, 0);
        };
        let base = self.row_starts.get(line).copied().unwrap_or(0);
        // A laid-out block has no columns: its first row stands for it.
        if self.laid_out.binary_search_by_key(&line, |block| block.start).is_ok() {
            return (base, 0);
        }
        let concealed = self.is_concealed(line);
        let wrap = entry.wrap(concealed);
        // A concealed line wraps its drawn text, so the column is found in
        // it: the cursor on a line drawn rendered (`App::line_rendered`), or
        // another pane's cursor.
        let col = if concealed { entry.cmap.display_index(col) } else { col };
        // A row's end is the next row's first char: that row holds it. Only
        // the last row holds its end, the end of the line, where Insert and
        // append put the cursor.
        let last = wrap.len().saturating_sub(1);
        for (i, (start, end)) in wrap.iter().enumerate() {
            if col >= *start && (col < *end || (i == last && col == *end)) {
                return (base + i, col - start);
            }
        }
        (base + wrap.len().saturating_sub(1), 0)
    }
}

/// Remove the opener's indentation from list fences and normalize line endings.
fn diagram_body(doc: &BufferState, block: &std::ops::Range<usize>) -> Option<String> {
    let rope = &doc.buffer.rope;
    let body = rope.slice(rope.line_to_char(block.start + 1)..rope.line_to_char(block.end - 1));
    if body.len_bytes() > MAX_SOURCE_BYTES {
        return None;
    }
    let indent = rope.line(block.start).chars().take_while(|ch| matches!(ch, ' ' | '\t')).count();
    let mut source = String::with_capacity(body.len_bytes());
    for line in body.to_string().lines() {
        let prefix = line.bytes().take(indent).take_while(|ch| matches!(ch, b' ' | b'\t')).count();
        source.push_str(&line[prefix..]);
        source.push('\n');
    }
    Some(source)
}

fn graphics_enabled(app: &App) -> bool {
    app.config.markdown.mermaid_graphics && app.image_protocol != crate::image::Protocol::None
}

/// The layout cached on an opening line, when the block fit.
fn layout_rows(entry: Option<&LineEntry>) -> Option<&[String]> {
    entry?.math.as_ref()?.rows.as_deref()
}

/// The TeX of a display block from its lines: the text between its `$$`
/// delimiters, each line's leading indentation removed, joined with '\n'.
fn math_source(lines: &[&str]) -> hidden::MathSource {
    let last = lines.len().saturating_sub(1);
    let mut out = hidden::MathSource::default();
    for (i, line) in lines.iter().enumerate() {
        let mut s = line.trim_start();
        if i == 0 {
            s = s.strip_prefix("$$").unwrap_or(s).trim_start();
        }
        if i == last {
            let t = s.trim_end();
            s = t.strip_suffix("$$").unwrap_or(t).trim_end();
        }
        if i > 0 {
            out.push("\n", i - 1);
        }
        out.push(s, i);
    }
    out
}

#[cfg(test)]
fn tex_display_of(lines: &[&str]) -> Option<String> {
    tex_display_source(lines).map(|source| source.text)
}

/// The TeX a TeX buffer's display block lays out, from its lines
/// (`local/tex-spec.md`, phase 2), or `None` when they do not read as one
/// block, which then shows as its source:
///
/// - `%` comments go (not `\%`), then the opener and its own closer:
///   `$$…$$`, `\[…\]`, `\begin{equation}…\end{equation}` (and
///   `equation*`, `displaymath`) leave their body; `align`, `align*`,
///   `gather` and `gather*` keep their `\begin`/`\end`, which the math
///   parser reads as an aligned grid or centred rows (`gather*` as
///   `gather`).
/// - `\label{…}`, `\tag{…}`, `\tag*{…}`, `\nonumber` and `\notag` go:
///   equation numbers and their names are output, not maths.
/// - Not a block: a first line that opens none, a last line that does not
///   end with its closer (text after it, `\] and so`), or a closer inside
///   (`\[ a \] \[ b \]` over two lines), which the highlighter's state
///   cannot tell from one region.
fn tex_display_source(lines: &[&str]) -> Option<hidden::MathSource> {
    use crate::render::markdown::block::TexOpener;
    let (opener, open_len) = TexOpener::of(lines.first()?)?;
    let mut source = hidden::MathSource::default();
    for (i, line) in lines.iter().enumerate() {
        let content = tex_uncommented(line);
        source.push(content.trim_start(), i);
        if content.len() == line.len() && i + 1 < lines.len() {
            source.push("\n", i);
        }
    }
    let text = source.text[open_len..].trim_end();
    let closes = |rest: &str| match opener {
        TexOpener::Dollars => rest.starts_with("$$").then_some(2),
        TexOpener::Bracket => rest.starts_with("\\]").then_some(2),
        TexOpener::Env(name) => {
            let arg = rest.strip_prefix("\\end")?;
            let (range, past) = crate::render::tex::env_arg(arg.as_bytes(), 0)?;
            (arg[range] == *name).then_some("\\end".len() + past)
        }
    };
    let close_at = match opener {
        TexOpener::Dollars | TexOpener::Bracket => text.len().checked_sub(2)?,
        TexOpener::Env(_) => text.rfind("\\end")?,
    };
    let (body, close) = (text.get(..close_at)?, &text[close_at..]);
    // An odd run of backslashes before the closer escapes it.
    let escaped = body.bytes().rev().take_while(|c| *c == b'\\').count() % 2 == 1;
    if escaped || closes(close) != Some(close.len()) || tex_has_closer(body, |rest| closes(rest).is_some()) {
        return None;
    }
    let body = tex_without_numbers(&source, open_len..open_len + close_at);
    let mut result = hidden::MathSource::default();
    match opener {
        TexOpener::Env(name @ ("align" | "align*" | "gather" | "gather*")) => {
            let name = if name == "gather*" { "gather" } else { name };
            result.push(&format!("\\begin{{{name}}}"), 0);
            result.copy(&body, 0..body.text.len());
            result.push(&format!("\\end{{{name}}}"), lines.len() - 1);
        }
        _ => {
            let start = body.text.len() - body.text.trim_start().len();
            let end = body.text.trim_end().len().max(start);
            result.copy(&body, start..end);
        }
    }
    Some(result)
}

/// `line` without its `%` comment: the first `%` that is not a control
/// symbol (`\%`).
fn tex_uncommented(line: &str) -> &str {
    let b = line.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'\\' => i += 2,
            b'%' => return &line[..i],
            _ => i += 1,
        }
    }
    line
}

/// Whether `text` contains a closer outside a control symbol: `\$$` is a
/// dollar and a `$`, and `\\]` is a line break and a `]`.
fn tex_has_closer(text: &str, closes: impl Fn(&str) -> bool) -> bool {
    let b = text.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if closes(&text[i..]) {
            return true;
        }
        i += if b[i] == b'\\' { 2 } else { 1 };
        while i < b.len() && !text.is_char_boundary(i) {
            i += 1;
        }
    }
    false
}

/// TeX `body` without `\label{…}`, `\tag{…}`, `\tag*{…}`, `\nonumber` and
/// `\notag`. Keep the source from the first unclosed metadata group on.
fn tex_without_numbers(source: &hidden::MathSource, range: std::ops::Range<usize>) -> hidden::MathSource {
    let start = range.start;
    let body = &source.text[range];
    let b = body.as_bytes();
    let mut out = hidden::MathSource::default();
    let mut i = 0;
    let mut kept = 0;
    let mut control_word = false;
    while i < b.len() {
        if b[i] != b'\\' {
            if i == kept && control_word && b[i].is_ascii_alphabetic() {
                out.push(" ", source.line_at(start + i));
            }
            control_word = false;
            i += 1;
            continue;
        }
        let name_end = (i + 1..b.len()).find(|&k| !b[k].is_ascii_alphabetic()).unwrap_or(b.len());
        let name = &body[i + 1..name_end];
        let past = match name {
            "nonumber" | "notag" => Some(name_end),
            "label" | "tag" => {
                let mut k = name_end;
                if name == "tag" && b.get(k) == Some(&b'*') {
                    k += 1;
                }
                while matches!(b.get(k), Some(b' ' | b'\t' | b'\n')) {
                    k += 1;
                }
                if b.get(k) == Some(&b'{') {
                    // An unclosed group has already scanned the rest of the block.
                    let Some(end) = brace_group_end(b, k) else { break };
                    Some(end)
                } else {
                    None
                }
            }
            _ => None,
        };
        match past {
            Some(past) => {
                out.copy(source, start + kept..start + i);
                i = past;
                kept = past;
            }
            // A control symbol is its `\` and one character: `\\label` is a
            // line break, then the word.
            None => {
                control_word = name_end != i + 1;
                i = if control_word { name_end } else { i + 2 };
            }
        }
    }
    out.copy(source, start + kept.min(body.len())..start + body.len());
    out
}

/// The offset past the brace group opening at `at`, or `None` if unclosed.
fn brace_group_end(b: &[u8], at: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut i = at;
    while i < b.len() {
        match b[i] {
            b'\\' => i += 1,
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Blank rows to leave after `line` — `layout.line_spacing`, minus the places
/// where air reads as damage rather than as breathing room.
fn spacer_rows(spacing: usize, doc: &BufferState, line: usize, n: usize) -> usize {
    // Nothing trails the last line: spacing is what separates two lines, and
    // below the last one there is no second line to separate from.
    if spacing == 0 || line + 1 >= n {
        return 0;
    }
    match doc.blocks.kinds.get(line) {
        // A blank line is ALREADY a gap. Spacing it as well would make every
        // paragraph break twice the size of the setting, which is the objection
        // that kept this feature unbuilt: Markdown source is not double-spaced
        // prose, it is prose with blank lines in it.
        Some(BlockKind::Blank) => 0,
        // A fence is a slab and a table is a grid. Both are shapes the reader
        // measures by eye, and a row of air inside one breaks the shape.
        Some(BlockKind::FenceOpen(_) | BlockKind::FenceBody { .. } | BlockKind::FrontMatter) => 0,
        Some(BlockKind::MathBlock) => match doc.blocks.kinds.get(line + 1) {
            Some(BlockKind::MathBlock) => 0,
            _ => spacing,
        },
        Some(BlockKind::Table) => match doc.blocks.kinds.get(line + 1) {
            Some(BlockKind::Table) => 0,
            _ => spacing,
        },
        _ => spacing,
    }
}

/// The TeX highlighter's state entering `line` of a TeX buffer, as the block
/// cache classified it.
fn tex_cont(doc: &BufferState, line: usize) -> TexCont {
    match doc.blocks.carry.get(line).map(|c| &c.open) {
        Some(Open::Tex(cont)) => *cont,
        _ => TexCont::None,
    }
}

/// The block kind `line` is drawn as: `[markdown] tables = false` opts out
/// of table rendering; the classifier stays as it is and the line simply
/// renders as the prose it also is. (`math = false` needs nothing here: the
/// classifier never opens a math block then, and `App::refresh_blocks`
/// rebuilds when the setting moves.)
fn drawn_kind(markdown: &MarkdownConfig, block: BlockKind) -> BlockKind {
    match block {
        BlockKind::Table if !markdown.tables => BlockKind::Paragraph,
        other => other,
    }
}

/// A line's inline spans. A TeX line has no Markdown inline spans: its
/// inline math is all that conceals in TeX, and none on a display block's
/// line, which is laid out whole or shown raw. Its highlighter needs the
/// state entering it.
fn inline_spans(app: &App, doc: &BufferState, block: &BlockKind, tex: TexCont, source: &str) -> Vec<InlineSpan> {
    if doc.buffer.syntax == Syntax::Tex {
        if *block == BlockKind::MathBlock {
            Vec::new()
        } else {
            crate::render::tex::math_spans(source, tex)
        }
    } else if block.allows_inline() {
        markdown::inline::scan_styled(source, &app.config.markdown)
    } else {
        Vec::new()
    }
}

/// A line's conceal map, from its drawn kind and inline spans.
///
/// A TeX display block's lines are drawn as one laid-out block or shown
/// as their source (`tex_display_of`): no line of one conceals by itself,
/// as a Markdown `$$` line does, since a line of `align` or an unclosed
/// region read alone is not maths. A paragraph has no ops of its own.
fn conceal_map(app: &App, doc: &BufferState, block: &BlockKind, source: &str, inline: &[InlineSpan], measure: u16) -> ConcealMap {
    let cfg = &app.config;
    let conceal_as = if doc.buffer.syntax == Syntax::Tex { &BlockKind::Paragraph } else { block };
    ConcealMap::build(
        source,
        conceal_as,
        inline,
        &ConcealCtx {
            glyphs: &cfg.glyphs,
            theme: &app.theme,
            measure,
            tab_width: cfg.editor.tab_width,
        },
    )
}

/// The conceal map `line` of the current document is drawn with, and its
/// source: the cache's entry when it still describes the line, else one built
/// for it alone. For the cursor on a concealed line, between frames: an edit
/// may have left the entry behind, and syncing the whole cache for one line
/// would rebuild the row index on every key.
pub(crate) fn line_conceal(app: &App, line: usize) -> Option<(String, ConcealMap)> {
    let doc = &app.docs[app.current()];
    if line >= doc.buffer.line_count() {
        return None;
    }
    static PARAGRAPH: BlockKind = BlockKind::Paragraph;
    let kind = doc.blocks.kinds.get(line).unwrap_or(&PARAGRAPH);
    let tex = if doc.buffer.syntax == Syntax::Tex { tex_cont(doc, line) } else { TexCont::None };
    let cache = doc.cache.borrow();
    if let Some(entry) = cache.entry(line).filter(|e| e.matches(&doc.buffer, line, kind, tex)) {
        return Some((entry.source.clone(), entry.cmap.clone()));
    }
    drop(cache);
    let source = doc.buffer.line_text(line);
    let block = drawn_kind(&app.config.markdown, kind.clone());
    let inline = inline_spans(app, doc, &block, tex, &source);
    let measure = match doc.cache.borrow().measure {
        0 => app.config.layout.measure,
        m => m,
    };
    let cmap = conceal_map(app, doc, &block, &source, &inline, measure);
    Some((source.to_string(), cmap))
}

/// Parse and wrap one line. The single scan is handed to both the styler and
/// the conceal map — the two used to scan the line independently.
///
/// `tex` is the TeX highlighter's state entering the line ([`tex_cont`]),
/// read only in a TeX buffer.
fn build(app: &App, doc: &BufferState, line: usize, block: BlockKind, tex: TexCont, measure: u16) -> LineEntry {
    let cfg = &app.config;
    let source = doc.buffer.line_text(line);

    let block = drawn_kind(&cfg.markdown, block);
    let is_tex = doc.buffer.syntax == Syntax::Tex;
    let inline = inline_spans(app, doc, &block, tex, &source);
    let mut styled = if is_tex {
        crate::render::tex::style_line(&source, tex, &app.theme)
    } else {
        markdown::style_line_with(
            &source,
            block.clone(),
            doc.buffer.syntax,
            &app.theme,
            &cfg.markdown,
            &inline,
            cfg.editor.tab_width,
        )
    };
    let guides = guides_for(&source, &block, cfg.editor.tab_width);
    indent::apply(&mut styled, &guides, &app.theme, &cfg.glyphs);

    // A TeX display block's lines are drawn as one laid-out block or shown
    // as their source (`tex_display_of`): no line of one conceals by itself,
    // as a Markdown `$$` line does, since a line of `align` or an unclosed
    // region read alone is not maths. A paragraph has no ops of its own.
    let cmap = conceal_map(app, doc, &block, &source, &inline, measure);
    let concealed = cmap.display_text(&source);

    // A wrapped list item's continuation lines up under its content.
    // Measured on each DISPLAY form separately — the marker it hangs off is a
    // different width revealed than concealed.
    let (hang_raw, hang_concealed) = if !cfg.layout.hanging_indent {
        (0, 0)
    } else if matches!(block, BlockKind::ListItem { .. }) {
        let tw = cfg.editor.tab_width as u16;
        (content_column(&source, 0, tw, ""), content_column(&concealed, 0, tw, &cfg.glyphs.indent_guide))
    } else if let BlockKind::Quote(depth) = block {
        quote_hang(&source, &concealed, depth, cfg)
    } else {
        (0, 0)
    };

    // A whole-line `![[…]]` draws its target instead of itself. Read here, in
    // the per-line parse, so the file is touched once per edit rather than once
    // per frame.
    //
    // `allows_inline` gates it for the same reason it gates the inline scan: in
    // a fence or in front matter the brackets are TEXT — someone documenting
    // the embed syntax must see what they wrote, not the file it names. It is
    // the rule `compile::expand` applies to the same construct on export.
    // Not in TeX, where `![[…]]` means nothing.
    let embed = if app.embed_mode.is_on() && block.allows_inline() && doc.buffer.syntax != Syntax::Tex {
        crate::transclude::compile::whole_line_embed(&source).map(|link| {
            let from = doc
                .buffer
                .path
                .clone()
                .unwrap_or_else(|| std::path::PathBuf::from("."));
            let draw = |text: &str, kind: &BlockKind, inner| preview::drawn(text, kind, &app.theme, cfg, inner);
            if app.config.markdown.mermaid_renderer.is_some() {
                preview::expand_with_diagrams(
                    &link, &from, &app.config.transclude, measure, app.embed_mode,
                    app.config.markdown.math, app.config.editor.tab_width, &draw,
                )
            } else {
                let expansion = preview::expand(
                    &link, &from, &app.config.transclude, measure, app.embed_mode,
                    app.config.markdown.math, app.config.editor.tab_width, &draw,
                );
                (expansion, Vec::new())
            }
        })
    } else {
        None
    };

    let leading_shift = cmap.leading_shift(&source, cfg.editor.tab_width);
    let inset = if cfg.layout.stable_gutter && cfg.layout.conceal && doc.buffer.syntax == Syntax::Markdown {
        (-leading_shift).clamp(0, i32::from(measure.saturating_sub(1))) as u16
    } else {
        0
    };
    // Each form's hang, measured from the text column and capped the way the
    // wrapper caps it, so drawing reserves exactly what wrapping left. The
    // raw first row starts `inset` cells in, so its content does too.
    let cap = measure.saturating_sub(MIN_WRAP_WIDTH);
    let hang_raw = if hang_raw == 0 { 0 } else { hang_raw.saturating_add(inset).min(cap) };
    let hang_concealed = hang_concealed.min(cap);
    // The concealed prefix may break after a bar the source writes with no
    // space after it (`>>text`); the raw wrap may break there too.
    let breaks = cmap.prefix_breaks(&source);

    // A table row's `|` columns are laid out by its author, in the source; word
    // wrap would break that layout onto several ragged rows instead of leaving
    // it aligned. Overflow past the measure is clipped at the pane edge, same
    // as any other unwrapped line.
    let (wrap_raw, wrap_concealed) = if block == BlockKind::Table {
        (no_wrap(&source), no_wrap(&concealed))
    } else {
        (
            wrap_with_inset(&source, measure, hang_raw, cfg.editor.tab_width, inset, &breaks),
            wrap_hanging(&concealed, measure, hang_concealed, cfg.editor.tab_width),
        )
    };

    let (embed, embed_diagrams) = match embed {
        Some((expansion, diagrams)) => (Some(expansion), diagrams),
        None => (None, Vec::new()),
    };
    LineEntry {
        wrap_raw,
        wrap_concealed,
        leading_shift,
        source,
        block,
        tex: if is_tex { tex } else { TexCont::None },
        styled,
        cmap,
        hang_raw,
        hang_concealed,
        embed,
        embed_diagrams,
        id: 0,
        math: None,
        shown: Default::default(),
    }
}

/// The hanging indent of a list item inside a quote, in each form: the
/// width the markers take, then the item's content column as it would be
/// outside the quote. Concealed, the markers are the bars and the rest is the
/// item's concealed form (`conceal::quote_ops`); raw, they are the markers
/// and the marker's space, and the rest is the view text, whose `pad` spaces
/// take the tab's other columns.
fn quote_hang(source: &str, concealed: &str, depth: u8, cfg: &crate::config::Config) -> (u16, u16) {
    let tw = cfg.editor.tab_width;
    let Some(inner) = crate::render::quote::Inner::of(source, depth, tw).filter(|i| i.is_item()) else {
        return (0, 0);
    };
    let hang = |lead: u16, content: u16| if content == 0 { 0 } else { lead + content };
    let markers: String = source.chars().take(inner.cut.keep).collect();
    let cut = &inner.cut;
    // A tab after the last marker reaches its stop in the source; the view
    // writes it as the marker's space and `pad` spaces, which the stop
    // stands in for.
    let lead_raw = if cut.pad > 0 {
        let at = usize::from(text_width(&markers, tw));
        (at + tab_stop(at, tw)) as u16
    } else {
        text_width(&markers, tw) + cut.skip as u16
    };
    let view: String = cut.view.chars().skip(cut.pad).collect();
    let raw = hang(lead_raw, content_column(&view, lead_raw, tw as u16, ""));
    let bars = crate::render::quote::bars(&cfg.glyphs.quote_bar, depth);
    let shown = match concealed.strip_prefix(bars.as_str()) {
        Some(rest) => {
            let lead = text_width(&bars, tw);
            hang(lead, content_column(rest, lead, tw as u16, &cfg.glyphs.indent_guide))
        }
        None => 0,
    };
    (raw, shown)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::markdown::block::BlockCache;
    use crate::test_support;
    use crate::text::cursor::Cursor;

    const MEASURE: u16 = 40;

    fn app_with(text: &str) -> App {
        let mut app = test_support::app_with(text);
        app.buffer.clear_dirty();
        app
    }

    /// Sync the way the event loop does: blocks first, then the render cache.
    fn sync(app: &mut App) -> u64 {
        app.refresh_blocks();
        let mut cache = app.cache.borrow_mut();
        cache.sync(app, MEASURE);
        cache.builds
    }

    fn doc() -> String {
        (0..200)
            .map(|i| format!("line {i} with some **bold** text\n"))
            .collect()
    }

    #[test]
    fn fence_outcome_prefers_a_picture_and_keeps_wide_text_as_a_preview() {
        use crate::render::diagrams::Diagrams;

        let mut renderer = Diagrams::stub(
            |source| Preview::Ready(vec![source.to_owned()].into()),
            test_support::sized_png(192, 96).into(),
        );
        let body = "👩‍💻abcdefghij";
        let mut key = OutcomeKey {
            revision: 0,
            measure: 12,
            picture_rows: 10,
            graphics: true,
            bordered: false,
            tab: 4,
            executable: "stub".into(),
        };
        renderer.request(&key.executable, body);
        renderer.request_png(&key.executable, body);
        assert!(renderer.complete());

        let FenceOutcome::Picture { picture, pad } = fence_outcome(&renderer, &key, Some(body), 2) else {
            panic!("a fitting picture takes precedence over wide text");
        };
        assert_eq!((picture.cols, pad), (10, 2));

        for (graphics, picture_rows) in [(false, 10), (true, 0)] {
            key.graphics = graphics;
            key.picture_rows = picture_rows;
            let FenceOutcome::Diagram(layout) = fence_outcome(&renderer, &key, Some(body), 2) else {
                panic!("wide text remains a diagram for clipping");
            };
            assert_eq!(layout.pad, 2);
            assert_eq!(layout.rows[0], body);
        }

        key.measure = 16;
        let FenceOutcome::Diagram(layout) = fence_outcome(&renderer, &key, Some(body), 2) else {
            panic!("the ZWJ emoji fits in two cells");
        };
        assert_eq!(layout.pad, 3);

        let zero_width = "\u{200d}";
        renderer.request(&key.executable, zero_width);
        assert!(renderer.complete());
        assert!(matches!(
            fence_outcome(&renderer, &key, Some(zero_width), 0),
            FenceOutcome::Status("Mermaid diagram does not fit"),
        ));
    }

    /// The fences' memos go with concealment: off, nothing is drawn as a
    /// diagram, and a fence deleted meanwhile would stay in them.
    #[test]
    fn fence_memos_are_dropped_with_concealment_off() {
        let mut app = app_with("intro\n```mermaid\ngraph TD\nA-->B\n```\nafter\n");
        app.config.layout.conceal = true;
        app.config.markdown.mermaid_renderer = Some("/nonexistent/shoin-merman".into());
        sync(&mut app);
        assert_eq!(app.cache.borrow().fences.len(), 1);
        app.config.layout.conceal = false;
        sync(&mut app);
        assert!(app.cache.borrow().fences.is_empty());
        app.config.layout.conceal = true;
        sync(&mut app);
        assert_eq!(app.cache.borrow().fences.len(), 1, "and come back with it");
    }

    /// A new `tab_width` (a config reload) rebuilds the block kinds: a tab's depth, and so which
    /// item a line is in, follows the new width on the next sync.
    #[test]
    fn changing_tab_width_rebuilds_the_block_cache() {
        let mut app = app_with("- a\n\t- b\n     ```\n     x\n     ```\n");
        let bounds = |app: &App| {
            crate::text::list::Lists::new(&app.buffer, &app.blocks.kinds, app.config.editor.tab_width).item_bounds(1)
        };
        sync(&mut app);
        assert!(matches!(app.blocks.kinds[1], BlockKind::ListItem { depth: 4, .. }));
        assert_eq!(bounds(&app), Some((1, 4)), "5 columns is past `b` at 4");
        app.config.editor.tab_width = 8;
        sync(&mut app);
        assert_eq!(app.blocks.tab_width, 8);
        assert!(matches!(app.blocks.kinds[1], BlockKind::ListItem { depth: 8, .. }));
        assert_eq!(bounds(&app), Some((1, 1)), "and short of `b` at 8");
        assert_eq!(app.blocks.kinds, BlockCache::build(&app.buffer, true, 8).kinds);
        app.config.editor.tab_width = 2;
        sync(&mut app);
        assert!(matches!(app.blocks.kinds[1], BlockKind::ListItem { depth: 2, .. }));
    }

    /// The cache styles and conceals emphasis in a link's text.
    #[test]
    fn emphasis_in_a_links_text_is_styled_and_concealed() {
        let mut app = app_with("[**bold** text](u)\n");
        sync(&mut app);
        let cache = app.cache.borrow();
        let entry = cache.entry(0).unwrap();
        let b = entry.styled.iter().find(|s| s.range.contains(&3)).unwrap();
        assert!(b.style.attrs.bold, "bold in the link: {:?}", entry.styled);
        assert_eq!(b.style.attrs.underline, app.theme.link_underline);
        assert_eq!(entry.cmap.display_text(&entry.source), "bold text");
    }

    /// The cache styles a link in emphasis as a link, bold still, and
    /// conceals its address.
    #[test]
    fn a_link_in_emphasis_is_styled_and_concealed() {
        let mut app = app_with("**see [docs](u)**\n");
        sync(&mut app);
        let cache = app.cache.borrow();
        let entry = cache.entry(0).unwrap();
        let d = entry.styled.iter().find(|s| s.range.contains(&7)).unwrap();
        assert_eq!(d.style.fg, app.theme.link, "{:?}", entry.styled);
        assert_eq!(d.style.attrs.bold, app.theme.bold_attr);
        assert_eq!(entry.cmap.display_text(&entry.source), "see docs");
    }

    /// A code span, an escape and a tag in a link's text are styled and
    /// concealed as outside one, and keep the link's color and underline.
    #[test]
    fn code_escapes_and_tags_in_a_links_text_are_styled() {
        let mut app = app_with("[run `make` \\* #tag](u)\n");
        sync(&mut app);
        let cache = app.cache.borrow();
        let entry = cache.entry(0).unwrap();
        let at = |col: usize| entry.styled.iter().find(|s| s.range.contains(&col)).unwrap().style;
        // `make`, the escaped `*`, then `tag`.
        for (col, bg) in [(6, app.theme.code_bg), (13, crate::render::theme::Color::None), (16, app.theme.tag_bg)] {
            let st = at(col);
            assert_eq!(st.fg, app.theme.link, "{col}: {:?}", entry.styled);
            assert_eq!(st.attrs.underline, app.theme.link_underline, "{col}");
            assert_eq!(st.bg, bg, "{col}");
        }
        assert_eq!(entry.cmap.display_text(&entry.source), "run make * tag");
    }

    /// Emphasis in a link in emphasis: the link's color, both attributes.
    #[test]
    fn emphasis_in_a_link_in_emphasis_is_styled() {
        let mut app = app_with("**see [_docs_](u)**\n");
        sync(&mut app);
        let cache = app.cache.borrow();
        let entry = cache.entry(0).unwrap();
        let d = entry.styled.iter().find(|s| s.range.contains(&9)).unwrap().style;
        assert_eq!(d.fg, app.theme.link, "{:?}", entry.styled);
        assert_eq!(d.attrs.bold, app.theme.bold_attr);
        assert_eq!(d.attrs.italic, app.theme.italic_attr);
        assert_eq!(entry.cmap.display_text(&entry.source), "see docs");
    }

    /// A second frame with nothing changed parses nothing.
    #[test]
    fn an_unchanged_frame_parses_nothing() {
        let mut app = app_with(&doc());
        let first = sync(&mut app);
        assert_eq!(first, 201, "the first sync parses the document once");
        assert_eq!(sync(&mut app), first, "a repeat frame is free");
    }

    /// Moving the cursor re-reveals lines but re-parses none of them: the raw
    /// and concealed forms are two views of one cached parse.
    #[test]
    fn cursor_movement_does_not_reparse() {
        let mut app = app_with(&doc());
        let before = sync(&mut app);
        app.buffer.cursor = Cursor::new(40, 0);
        app.active = crate::render::conceal::ActiveSet { start: 40, end: 40 };
        assert_eq!(sync(&mut app), before);
    }

    /// Editing one line in place re-parses that line only.
    #[test]
    fn an_in_place_edit_reparses_one_line() {
        let mut app = app_with(&doc());
        let before = sync(&mut app);
        app.buffer.insert_str(Cursor::new(40, 0), "x");
        assert_eq!(sync(&mut app) - before, 1);
    }

    /// Only the lines an edit touched are compared with their text; the rest
    /// are checked against their block kind alone. Opening a fence far above
    /// still restyles every line below it, through the kind, and every entry
    /// still holds its own line's text after edits that add, remove and undo
    /// lines.
    #[test]
    fn lines_outside_an_edit_follow_their_block_kind_and_text() {
        let mut app = app_with(&doc());
        sync(&mut app);
        app.buffer.insert_str(Cursor::new(10, 0), "```\n");
        sync(&mut app);
        {
            let cache = app.cache.borrow();
            let kinds = &app.blocks.kinds[..app.buffer.line_count()];
            for (line, kind) in kinds.iter().enumerate().skip(11) {
                assert_eq!(&cache.entry(line).unwrap().block, kind, "line {line}");
            }
        }
        let start = app.buffer.char_index(Cursor::new(30, 3));
        app.buffer.delete_chars(start, start + 60);
        app.buffer.insert_str(Cursor::new(150, 0), "a\nb\n");
        sync(&mut app);
        app.buffer.undo();
        sync(&mut app);
        let cache = app.cache.borrow();
        for line in 0..app.buffer.line_count() {
            let entry = cache.entry(line).unwrap();
            assert_eq!(entry.source, app.buffer.line_text(line), "line {line}");
            assert_eq!(entry.block, app.blocks.kinds[line], "line {line}");
        }
    }

    /// Splitting a line shifts every line below it. The splice moves their
    /// entries along instead of re-parsing the rest of the document.
    #[test]
    fn inserting_a_line_keeps_the_lines_below_cached() {
        let mut app = app_with(&doc());
        let before = sync(&mut app);
        app.buffer.insert_str(Cursor::new(40, 5), "\n");
        let parsed = sync(&mut app) - before;
        assert!(parsed <= 2, "expected the split line's two halves, got {parsed}");
    }

    /// Joining two lines likewise costs one parse, not the tail of the file.
    #[test]
    fn deleting_a_line_keeps_the_lines_below_cached() {
        let mut app = app_with(&doc());
        let before = sync(&mut app);
        let start = app.buffer.char_index(Cursor::new(40, 0));
        let end = app.buffer.char_index(Cursor::new(41, 0));
        app.buffer.delete_chars(start, end);
        let parsed = sync(&mut app) - before;
        assert!(parsed <= 2, "expected one merged line, got {parsed}");
    }

    /// Where the splice adds or removes entries inside the touched span is only
    /// a guess; verification is what guarantees the cache is right there. Two
    /// edits whose line-count changes cancel out make that guess wrong for
    /// every line between them, and the content still matches.
    #[test]
    fn verification_survives_a_wrong_splice_guess() {
        let mut app = app_with("alpha\nbravo\ncharlie\ndelta\n");
        sync(&mut app);
        let start = app.buffer.char_index(Cursor::new(0, 5));
        app.buffer.delete_chars(start, start + 1); // join lines 0 and 1
        app.buffer.insert_str(Cursor::new(2, 0), "echo\n");
        sync(&mut app);

        let cache = app.cache.borrow();
        for line in 0..app.buffer.line_count() {
            assert_eq!(
                cache.entry(line).map(|e| e.source.as_str()),
                Some(app.buffer.line_text(line).as_str()),
                "line {line} out of step with the buffer"
            );
        }
    }

    /// Fenced code reaches the styler with its language and lexer state, so a
    /// keyword, a string and a comment each get their own color — through the
    /// block cache and the render cache, the way a frame gets them.
    #[test]
    fn a_fenced_block_is_highlighted_in_its_language() {
        let mut app = app_with("```rust\nlet s = \"hi\"; // note\n```\n");
        sync(&mut app);
        let cache = app.cache.borrow();
        let entry = cache.entry(1).expect("the body line is cached");
        let fg = |col: usize| {
            entry
                .styled
                .iter()
                .find(|s| s.range.contains(&col))
                .map(|s| s.style.fg)
        };
        let source = &entry.source;
        assert_eq!(fg(0), Some(app.theme.syntax_keyword), "`let` in {source:?}");
        assert_eq!(fg(source.find('"').unwrap()), Some(app.theme.syntax_string));
        assert_eq!(fg(source.find('/').unwrap()), Some(app.theme.syntax_comment));
        // The slab still runs under all of it.
        assert!(entry.styled.iter().all(|s| s.style.bg == app.theme.code_bg));
    }

    /// A language nobody taught it, and the setting turned off, both land on the
    /// flat slab this drew before highlighting existed.
    #[test]
    fn an_unknown_language_and_a_disabled_setting_stay_flat() {
        let mut app = app_with("```brainfuck\nlet x = 1;\n```\n");
        sync(&mut app);
        let flat = |app: &App| {
            let cache = app.cache.borrow();
            let entry = cache.entry(1).unwrap();
            entry.styled.iter().all(|s| s.style.fg == app.theme.code)
        };
        assert!(flat(&app), "an unknown info string is not highlighted");

        let mut app = app_with("```rust\nlet x = 1;\n```\n");
        app.config.markdown.code_syntax = false;
        sync(&mut app);
        assert!(flat(&app), "code_syntax = false is not highlighted");
    }

    /// Line spacing puts rows in the index that belong to no line's text — and
    /// leaves out the ones that would read as damage.
    #[test]
    fn line_spacing_adds_rows_that_belong_to_no_line() {
        let mut app = app_with("alpha\n\nbravo\n");
        let plain = {
            sync(&mut app);
            app.cache.borrow().total_rows()
        };

        app.config.layout.line_spacing = 1;
        sync(&mut app);
        let cache = app.cache.borrow();
        assert!(cache.total_rows() > plain, "spacing adds rows");

        let row = |r: usize| cache.row(r).expect("row in range");
        assert!(!row(0).is_spacer(), "the line itself comes first");
        assert!(row(1).is_spacer(), "then its spacing");
        assert_eq!(row(1).line(), 0, "which answers with the line it follows");
        assert!(!row(1).editable, "there is nothing in the rope behind it");
        // The blank line between the paragraphs is already a gap: it draws its
        // own row and no spacing, so the break stays ONE row wider than the
        // spacing inside a paragraph rather than twice it.
        assert!(!row(2).is_spacer());
        assert_eq!(row(2).line(), 1);
        assert!(!row(3).is_spacer());
        assert_eq!(row(3).line(), 2);

        // The cursor still locates onto content, never onto air.
        let (r, _) = cache.locate(2, 0);
        assert_eq!(r, 3);
    }

    /// A fenced block is a slab and a table is a grid. Neither takes spacing
    /// between its rows, or the shape breaks.
    #[test]
    fn line_spacing_leaves_fences_and_tables_alone() {
        let mut app = app_with("```\none\ntwo\n```\n| a | b |\n|---|---|\n| 1 | 2 |\n");
        app.config.layout.line_spacing = 2;
        sync(&mut app);
        let cache = app.cache.borrow();

        // Lines 0..=2 are the fence's opener and body; 4..=6 are the table.
        for line in [0, 1, 2, 4, 5] {
            let start = cache.locate(line, 0).0;
            let next = cache.locate(line + 1, 0).0;
            assert_eq!(next - start, 1, "line {line} gained spacing it should not have");
        }
        // The row after the closing fence is spacing, not the table.
        let close = cache.locate(3, 0).0;
        assert!(cache.row(close + 1).unwrap().is_spacer());
    }

    /// Rows are indexed, not materialized: the row index answers where a line
    /// starts and what a row holds without building a row per line.
    #[test]
    fn row_index_tracks_wrapped_lines() {
        let mut app = app_with("short\nthis line is long enough that it wraps across the measure\n");
        sync(&mut app);
        let cache = app.cache.borrow();

        assert_eq!(cache.row(0).unwrap().line(), 0);
        assert_eq!(cache.row(1).unwrap().line(), 1);
        assert!(cache.total_rows() > 3, "the long line should wrap");

        // Every row maps back to a line, in order, with no gaps.
        let mut prev = 0;
        for r in 0..cache.total_rows() {
            let row = cache.row(r).expect("row in range");
            assert!(row.line() >= prev);
            prev = row.line();
        }
        assert!(cache.row(cache.total_rows()).is_none());

        // `locate` is the inverse: it lands on a row that contains the column.
        let (row, off) = cache.locate(1, 30);
        let vr = cache.row(row).unwrap();
        assert_eq!(vr.line(), 1);
        assert_eq!(vr.start_col + off, 30);
    }

    /// The same rule `compile::expand` follows: a `![[…]]` inside a fence is
    /// the syntax being documented, so it must draw as itself and not as a box
    /// full of somebody else's file.
    #[test]
    fn a_fenced_embed_does_not_expand_on_screen() {
        let d = std::env::temp_dir().join(format!(
            "shoin-cache-fence-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("frag.md"), "FRAGMENT\n").unwrap();

        let mut app = app_with("```markdown\n![[frag]]\n```\n\n![[frag]]\n");
        app.buffer.path = Some(d.join("comp.md"));
        app.embed_mode = crate::transclude::Mode::Short;
        // Park the cursor away from both, so neither line is active.
        app.buffer.cursor = Cursor::new(0, 0);
        sync(&mut app);

        let cache = app.cache.borrow();
        assert!(
            cache.entry(1).unwrap().embed.is_none(),
            "the fenced example is literal"
        );
        assert!(
            cache.entry(4).unwrap().embed.is_some(),
            "the real embed still expands"
        );
        drop(cache);
        std::fs::remove_dir_all(&d).ok();
    }


    /// RULE 1 of the validity rule, held to its word: a frame at an unchanged
    /// revision does not walk the document at all.
    ///
    /// This is a PERFORMANCE assertion with a correctness twin below, and it is
    /// worth a test because the rule was written in the module doc and then not
    /// implemented — a cursor key on a 512 KB document was comparing every
    /// character of every line off the rope before drawing a row.
    #[test]
    fn an_unchanged_frame_does_not_verify() {
        let mut app = app_with(&doc());
        sync(&mut app);
        let walks = app.cache.borrow().verifications;

        // Frames that change what is DRAWN but not what is parsed: a cursor
        // move, a re-reveal, a scroll.
        for line in [10usize, 40, 120] {
            app.buffer.cursor = Cursor::new(line, 0);
            app.active = crate::render::conceal::ActiveSet { start: line, end: line };
            sync(&mut app);
        }
        assert_eq!(
            app.cache.borrow().verifications,
            walks,
            "an unchanged revision must not re-walk the document"
        );

        // An edit is the thing that does earn a walk.
        app.buffer.insert_str(Cursor::new(40, 0), "x");
        sync(&mut app);
        assert_eq!(app.cache.borrow().verifications, walks + 1);
    }

    /// A batch of edits absorbed between two frames costs ONE walk, not one
    /// per edit — the property `App::step` buys by draining the event queue
    /// before it draws.
    ///
    /// This is the freeze, stated as arithmetic. A verification walk is
    /// O(lines), and a paste is one key event per character already sitting in
    /// the queue. Drawing between two of them made the cost of a paste
    /// O(characters x lines): 10 KB into a 5 000-line document took a minute of
    /// terminal that answered nothing. Nobody could have read those frames
    /// anyway — each was on screen only for as long as it took to compute the
    /// next one.
    ///
    /// The assertion is deliberately on the WALK and not on wall-clock time:
    /// what went wrong was never the speed of any one frame, it was how many
    /// frames a paste asked for.
    #[test]
    fn a_batch_of_edits_costs_one_walk() {
        let mut app = app_with(&doc());
        sync(&mut app);
        let walks = app.cache.borrow().verifications;

        // 500 characters typed into the document with no frame between them,
        // which is what a paste looks like from inside the event loop.
        for i in 0..500 {
            app.buffer.insert_str(Cursor::new(40, 0), "x");
            assert_eq!(
                app.cache.borrow().verifications,
                walks,
                "edit {i} must not walk the document on its own"
            );
        }

        sync(&mut app);
        assert_eq!(
            app.cache.borrow().verifications,
            walks + 1,
            "the whole batch is one walk — a frame per edit is the freeze"
        );

        // …and the batch still lands in full. Coalescing changes WHEN the
        // document is re-read, never what it says.
        assert!(
            app.buffer.line_text(40).starts_with(&"x".repeat(500)),
            "every absorbed edit has to be in the buffer"
        );
    }

    /// The correctness twin: the fast path must never outlive the thing that
    /// justifies it. A changed measure, theme or embed mode re-parses even
    /// though the revision has not moved.
    #[test]
    fn the_fast_path_yields_to_everything_that_invalidates_a_parse() {
        let mut app = app_with("# heading\nsome **bold** text\n");
        app.refresh_blocks();
        {
            let mut c = app.cache.borrow_mut();
            c.sync(&app, MEASURE);
        }
        let before = app.cache.borrow().builds;

        // A different measure is a different wrap and a different conceal.
        {
            let mut c = app.cache.borrow_mut();
            c.sync(&app, MEASURE - 10);
        }
        assert!(app.cache.borrow().builds > before, "a resize re-parses");

        // A different theme is a different style key.
        let after_resize = app.cache.borrow().builds;
        app.theme.text = crate::render::theme::Color::Indexed(9);
        {
            let mut c = app.cache.borrow_mut();
            c.sync(&app, MEASURE - 10);
        }
        assert!(
            app.cache.borrow().builds > after_resize,
            "a theme change re-parses"
        );
    }


    /// The transclude half of the same premise: these settings reach an
    /// embed's expansion, so changing one has to re-parse the `![[…]]` lines.
    #[test]
    fn a_transclude_change_invalidates_the_parse() {
        let mut app = app_with("text\n");
        app.refresh_blocks();
        {
            let mut c = app.cache.borrow_mut();
            c.sync(&app, MEASURE);
        }
        let before = app.cache.borrow().builds;

        app.config.transclude.heading_offset += 1;
        {
            let mut c = app.cache.borrow_mut();
            c.sync(&app, MEASURE);
        }
        assert!(
            app.cache.borrow().builds > before,
            "a transclude setting reaches build(), so it must invalidate"
        );
    }

    /// `StyleKey` has to name EVERY input `build` reads that is not the line's
    /// own text — that is the premise the whole fast path rests on. Two of them
    /// were missing, and the bug predates the fast path: `matches()` compares
    /// only the source and the block, so a `hanging_indent` change never
    /// invalidated anything even when every line was re-verified.
    #[test]
    fn a_layout_change_that_reaches_the_parse_invalidates_it() {
        let mut app = app_with("- a list item long enough to wrap at this measure indeed\n");
        app.config.layout.hanging_indent = true;
        app.refresh_blocks();
        {
            let mut c = app.cache.borrow_mut();
            c.sync(&app, MEASURE);
        }
        let hung = app.cache.borrow().entry(0).unwrap().hang(false);
        assert!(hung > 0, "a list item hangs when the setting is on");

        app.config.layout.hanging_indent = false;
        {
            let mut c = app.cache.borrow_mut();
            c.sync(&app, MEASURE);
        }
        assert_eq!(
            app.cache.borrow().entry(0).unwrap().hang(false),
            0,
            "turning hanging_indent off must re-parse the line"
        );
    }

    /// Raw LaTeX runs long and the editor has no sideways scroll, so a math
    /// line wraps like the paragraph it was before math existed.
    #[test]
    fn long_math_lines_wrap() {
        let mut app = app_with(
            "x\n$$\\frac{\\partial^2 u}{\\partial t^2} = c^2 \\nabla^2 u + f(x, t) + g(x, t)$$\n",
        );
        sync(&mut app);
        let cache = app.cache.borrow();
        assert_eq!(cache.entry(1).unwrap().block, BlockKind::MathBlock);
        assert!(cache.total_rows() > 3, "the raw line should wrap at the measure");
    }

    #[test]
    fn lone_dollar_line_followed_by_heading_with_math_disabled() {
        let mut app = app_with("$$\n# Heading\n$$\\alpha$$\n");
        app.config.markdown.math = false;
        sync(&mut app);
        // The block cache follows the setting, not only the render cache:
        // list editing and table motions read these kinds too.
        assert_eq!(
            app.blocks.kinds[..3],
            [BlockKind::Paragraph, BlockKind::Heading(1), BlockKind::Paragraph]
        );
        let cache = app.cache.borrow();
        assert_eq!(cache.entry(0).unwrap().block, BlockKind::Paragraph);
        assert_eq!(cache.entry(1).unwrap().block, BlockKind::Heading(1));
        assert_eq!(cache.entry(2).unwrap().block, BlockKind::Paragraph);
    }

    /// A sync that runs between an edit and `refresh_blocks` sees the old
    /// block kinds at the new revision. The kinds that catch up afterwards,
    /// at the same revision, still reach the entries and the row index: here
    /// an opened fence turns the prose below it into code.
    #[test]
    fn kinds_that_catch_up_at_the_same_revision_reach_the_entries() {
        let mut app = app_with("alpha\nbravo\ncharlie\n");
        sync(&mut app);
        app.buffer.insert_exact(Cursor::new(0, 0), "```\n");
        // Ahead of the kinds: they still describe the text before the edit.
        app.cache.borrow_mut().sync(&app, MEASURE);
        let builds = sync(&mut app);
        let cache = app.cache.borrow();
        let block = &cache.entry(2).unwrap().block;
        assert!(matches!(block, BlockKind::FenceBody { .. }), "{block:?}");
        assert_eq!(block, &app.blocks.kinds[2]);
        drop(cache);
        assert_eq!(sync(&mut app), builds, "and settles there");
    }

    /// The TeX a TeX display block lays out: delimiters off (`align` and
    /// `gather` kept as environments), comments, labels, tags and
    /// `\nonumber` gone; `None` for what is not one block.
    #[test]
    fn tex_display_of_strips_delimiters_and_numbers() {
        let of = |lines: &[&str]| super::tex_display_of(lines);
        assert_eq!(of(&["$$", "x^2", "$$"]).as_deref(), Some("x^2"));
        assert_eq!(of(&["  \\[ \\frac{a}{b} \\]"]).as_deref(), Some("\\frac{a}{b}"));
        assert_eq!(
            of(&["\\begin{equation}", "  E = mc^2 \\label{eq:e} % energy", "\\end{equation}"]).as_deref(),
            Some("E = mc^2")
        );
        assert_eq!(of(&["\\begin{equation*} a \\tag*{x} \\end{equation*}"]).as_deref(), Some("a"));
        assert_eq!(
            of(&["\\begin{align}", "a &= b \\tag{1} \\\\", "c &= d \\nonumber", "\\end{align}"]).as_deref(),
            Some("\\begin{align}\na &= b  \\\\\nc &= d \n\\end{align}")
        );
        assert_eq!(of(&["\\begin{gather*}", "a \\notag", "\\end{gather*}"]).as_deref(), Some("\\begin{gather}\na \n\\end{gather}"));
        // `\%` is a percent sign, `\\label` a line break and a word.
        assert_eq!(of(&["\\[ 50\\% \\\\label \\]"]).as_deref(), Some("50\\% \\\\label"));
        // Not one block: text after the closer, another closer inside, an
        // escaped closer, an unclosed label.
        assert_eq!(of(&["\\[", "x", "\\] and so"]), None);
        assert_eq!(of(&["\\[ a \\]", "\\[ b \\]"]), None);
        assert_eq!(of(&["$$", "x \\$$"]), None);
        assert_eq!(of(&["\\[ a \\label{x \\]"]).as_deref(), Some("a \\label{x"));
    }

    #[test]
    fn tex_display_of_keeps_control_words_separate_from_following_letters() {
        for metadata in [r"\label{eq:a}", r"\tag{A}", r"\tag*{A}", r"\nonumber\label{eq:a}", r"\notag\tag{A}"] {
            let line = format!(r"\[\alpha{metadata}x\]");
            let body = super::tex_display_of(&[&line]).unwrap();
            assert_eq!(crate::render::math::layout(&body, 80).unwrap(), ["αx"], "{line}");
        }
    }

    #[test]
    fn tex_display_of_accepts_spaced_environment_delimiters() {
        let of = |lines: &[&str]| super::tex_display_of(lines);
        assert_eq!(of(&[r"\begin {equation}", "x^2", r"\end{equation}"]).as_deref(), Some("x^2"));
        assert_eq!(of(&[r"\begin{equation}", "x^2", r"\end {equation}"]).as_deref(), Some("x^2"));
        assert_eq!(
            of(&["\\begin\t{align} a &= b \\end {align}"]).as_deref(),
            Some(r"\begin{align} a &= b \end{align}")
        );
        assert_eq!(of(&[r"\begin{equation} a \end {equation}", r"\begin{equation} b \end{equation}"]), None);
    }

    #[test]
    fn tex_display_of_handles_many_unclosed_labels_quickly() {
        let body = r"\label{".repeat(20_000);
        let start = std::time::Instant::now();
        assert_eq!(super::tex_display_of(&[r"\[", &body, r"\]"]).as_deref(), Some(body.as_str()));
        assert!(start.elapsed() < std::time::Duration::from_secs(2), "{:?}", start.elapsed());
    }

    #[test]
    fn tex_display_of_removes_metadata_with_arguments_on_the_next_line() {
        assert_eq!(
            super::tex_display_of(&[r"\[", r"x^2 \label", "  {eq:x}", r"\tag*", "\t{A}", r"\]"]).as_deref(),
            Some("x^2")
        );
    }

    #[test]
    fn tex_display_of_drops_the_line_ending_after_a_comment() {
        let body = super::tex_display_of(&[r"\[\text{inter% comment", r"national}\]"]).unwrap();
        assert_eq!(crate::render::math::layout(&body, 80).unwrap(), ["international"]);
    }
}
