//! Pass A — per-line block classification with a cached state vector.
//!
//! State crosses lines in two ways, both captured by `Carry`: the block a
//! line may be inside (a fence, front matter, a table, a math block), and the
//! list items it may be inside, which set where a nested fence or heading is
//! measured from. Carry state is small, so incremental invalidation is cheap:
//! after edits touching lines L..=M, rescan forward from L and STOP at the
//! first line past M where the recomputed carry matches the cached carry. A
//! typical paragraph edit terminates after one line.

use super::code::{self, Cont, Lang};
use crate::text::buffer::{Buffer, Syntax};
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Marker {
    Dash,
    Star,
    Plus,
    Ordered,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlockKind {
    Heading(u8),
    /// Opening fence, carrying its info string.
    FenceOpen(String),
    /// A line inside a fence, carrying what it takes to highlight it: the
    /// language its opener named and the lexer state ENTERING
    /// this line. Both are part of the kind because the render cache re-parses
    /// a line whose kind changed — which is exactly what must happen when an
    /// unterminated string above it opens or closes.
    FenceBody { lang: Option<Lang>, cont: Cont },
    FenceClose,
    /// `---` delimited YAML, only at the very head of the file.
    FrontMatter,
    Quote(u8),
    ListItem {
        depth: u8,
        marker: Marker,
        /// `Some(false)` = `- [ ]`, `Some(true)` = `- [x]`
        checked: Option<bool>,
    },
    /// Line containing unescaped `|` with a delimiter row above it.
    Table,
    /// `---`, `***`, `___`
    Rule,
    Blank,
    Paragraph,
    /// A line inside or delimiting a display math block ($$).
    MathBlock,
}

/// The state that crosses a line boundary.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Carry {
    /// The block the next line is inside, if any.
    pub open: Open,
    /// The list items the next line may be inside.
    pub items: Items,
}

impl Carry {
    /// Whether the line this state follows is inside a list item.
    pub fn in_list(&self) -> bool {
        !self.items.open.is_empty()
    }

    /// How many list items are open.
    #[cfg(test)]
    pub(crate) fn items_open(&self) -> usize {
        self.items.open.len()
    }
}

impl From<Open> for Carry {
    fn from(open: Open) -> Self {
        Carry { open, items: Items::default() }
    }
}

/// A block that runs on past the line that opened it.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum Open {
    #[default]
    None,
    /// Inside a fenced block opened with this fence string, in the language its
    /// info string named, with the code lexer in this state. `base` is the
    /// column the opener's indent counted from (the text column of the list
    /// item it is in, else 0): a closer indented 4 or more columns past it,
    /// counted with tab stops ([`tab_stop_cols`]) or, when that is less, with
    /// `tab_width`, is a body line, as in CommonMark (`closer_cols`).
    InFence { fence: String, lang: Option<Lang>, cont: Cont, base: u16 },
    InFrontMatter,
    /// A table's delimiter row has been seen; the rows that follow belong to it
    /// until a line without a `|` ends it.
    InTable,
    InMath,
    /// In a TeX buffer: what the TeX highlighter has open
    /// ([`crate::render::tex::TexCont`], never `None`: a line that leaves
    /// nothing open carries [`Open::None`]). The Markdown classifier never
    /// sees it.
    Tex(crate::render::tex::TexCont),
}

impl Open {
    /// Whether a display math block is open: Markdown's `$$`, or a TeX
    /// display region whose lines are drawn ([`tex_draws`]).
    pub fn in_math(&self) -> bool {
        match self {
            Open::InMath => true,
            Open::Tex(cont) => tex_draws(*cont),
            _ => false,
        }
    }
}

/// The list items open above a line, outermost first, as (marker column, text
/// column) pairs, with marker columns strictly increasing.
///
/// A line is inside an item when it is indented deeper than the item's
/// marker, or is a lazy continuation of its text, or is blank (the next
/// non-blank line decides): the rule `Lists::bounds` applies in the editor.
/// Inside an item, a fence, `$$` block, heading or rule is measured from the
/// item's text column, as CommonMark measures it: under `10. ` a fence at
/// column 4 is a fence, not indented code.
///
/// Shared, not copied: every line of a list carries the same stack until an
/// item opens or closes, so a clone is a count bump.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Items {
    open: Rc<[(u16, u16)]>,
    /// What the line before was, which lazy continuation depends on. Always
    /// `Other` with no item open, so prose outside lists carries nothing.
    after: After,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum After {
    #[default]
    Other,
    /// Paragraph text or an item's own line: a paragraph line may follow it
    /// lazily, at any indent.
    Text,
    /// A display math line: another display block may follow it lazily.
    Math,
}

impl After {
    fn of(kind: &BlockKind) -> After {
        match kind {
            BlockKind::Paragraph | BlockKind::ListItem { .. } => After::Text,
            BlockKind::MathBlock => After::Math,
            _ => After::Other,
        }
    }
}

impl Items {
    /// How many of the open items a line at `indent` is deeper than.
    fn kept(&self, indent: usize) -> usize {
        self.open.iter().take_while(|&&(marker, _)| usize::from(marker) < indent).count()
    }

    /// The column blocks are measured from inside the first `kept` items.
    fn base(&self, kept: usize) -> usize {
        match kept {
            0 => 0,
            k => usize::from(self.open[k - 1].1),
        }
    }

    /// The items open after a line that is not inside a running block.
    ///
    /// This is `Lists::bounds`'s rule, line by line: keep it in step with
    /// `Lists::measure`.
    fn next(&self, line: &str, indent: usize, kept: usize, kind: &BlockKind, tab: usize) -> Items {
        let stays = match (kind, self.after) {
            // A blank line closes nothing yet: the next line decides.
            (BlockKind::Blank, _) => true,
            (BlockKind::Paragraph, After::Text) => true,
            (BlockKind::MathBlock, After::Text | After::Math) => true,
            _ => kept == self.open.len(),
        };
        let open = match kind {
            BlockKind::ListItem { .. } => {
                let col = |c: usize| c.min(u16::MAX as usize) as u16;
                let item = (col(indent), col(item_text_col(line, tab)));
                self.open[..kept].iter().copied().chain([item]).collect()
            }
            _ if stays => self.open.clone(),
            _ => self.open[..kept].into(),
        };
        self.with(open, kind)
    }

    /// These items, after a line of `kind` inside a running block.
    fn after_line(&self, kind: &BlockKind) -> Items {
        self.with(self.open.clone(), kind)
    }

    fn with(&self, open: Rc<[(u16, u16)]>, kind: &BlockKind) -> Items {
        let after = match open.is_empty() {
            true => After::Other,
            false => After::of(kind),
        };
        Items { open, after }
    }
}

/// The column an item line's text starts at, CommonMark's way: past the
/// marker and the 1 to 4 spaces after it. With none (an empty item), nothing
/// after them, or 5 or more, one column past the marker. A tab counts `tab`
/// columns, as `indent_cols` counts it.
pub(crate) fn item_text_col(line: &str, tab: usize) -> usize {
    let tab = tab.max(1);
    let ws = |c: char| match c {
        ' ' => Some(1),
        '\t' => Some(tab),
        _ => None,
    };
    let mut chars = line.chars().peekable();
    let mut col = 0;
    while let Some(w) = chars.peek().copied().and_then(ws) {
        col += w;
        chars.next();
    }
    while chars.next_if(char::is_ascii_digit).is_some() {
        col += 1;
    }
    // The bullet, or the ordinal's `.` / `)`.
    chars.next();
    col += 1;
    let marker_end = col;
    while let Some(w) = chars.peek().copied().and_then(ws) {
        col += w;
        chars.next();
    }
    let gap = col - marker_end;
    if chars.peek().is_none() || gap == 0 || gap > 4 {
        marker_end + 1
    } else {
        col
    }
}

/// Cached classification, parallel to the buffer's lines.
pub struct BlockCache {
    pub kinds: Vec<BlockKind>,
    /// Carry state ENTERING each line. `carry[i]` is the state before line i.
    pub carry: Vec<Carry>,
    pub revision: u64,
    /// `[markdown] math` as it was when the cache was built. The setting
    /// changes what a `$$` line opens, so flipping it means a rebuild.
    pub math: bool,
    /// `tab_width` as it was when the cache was built. It sets how deep a
    /// tabbed line is, so which item the line is in: changing it means a
    /// rebuild too.
    pub tab_width: usize,
    /// Whether the buffer was TeX when the cache was built. A TeX buffer has
    /// no Markdown structure: every line is [`BlockKind::Blank`],
    /// [`BlockKind::Paragraph`] or a TeX display block's
    /// [`BlockKind::MathBlock`] ([`classify_in`]). `:saveas` across `.tex`
    /// means a rebuild.
    pub tex: bool,
    /// Whether a display math block is still open leaving the last line: the
    /// carry after it, which no entry of `carry` holds. Kept so that telling
    /// a block closed on the last line from one left open there needs no
    /// second read of that line.
    pub math_open_at_end: bool,
    /// The closed display math blocks (`render::hidden::math_blocks`), found
    /// on the first lookup after the kinds change and kept until they change
    /// again: a cursor move looks a block up in this list rather than walking
    /// the kinds.
    pub(crate) closed_math: std::cell::OnceCell<Vec<std::ops::Range<usize>>>,
    /// Closed Mermaid fences, discovered from the classified lines on demand.
    pub(crate) closed_mermaid: std::cell::OnceCell<Vec<std::ops::Range<usize>>>,
    /// Which classification this is: a number no other build or rescan in
    /// the process has, taken by every [`BlockCache::build_from`] and
    /// [`BlockCache::invalidate_from`]. The revision cannot say that: a
    /// buffer swapped for another at the same revision
    /// (`App::open_unnamed`) gets new kinds under the same number. The render
    /// cache keys on this instead.
    pub generation: u64,
}

/// The next [`BlockCache::generation`]. Process-wide, so two documents'
/// caches never share one either.
fn next_generation() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

impl BlockCache {
    pub fn build(buffer: &Buffer, math: bool, tab_width: usize) -> Self {
        Self::build_from(buffer, math, tab_width, Carry::default())
    }

    /// Whether this cache was built under these settings; if not, every
    /// line may be wrong, not just an edited one.
    pub fn built_for(&self, math: bool, tab_width: usize) -> bool {
        self.math == math && self.tab_width == tab_width
    }

    /// [`BlockCache::built_for`], and for `buffer`'s file type.
    pub fn built_for_buffer(&self, buffer: &Buffer, math: bool, tab_width: usize) -> bool {
        self.built_for(math, tab_width) && self.tex == (buffer.syntax == Syntax::Tex)
    }

    /// `build` for a buffer that starts in the middle of a document, entered
    /// with the state `entering`.
    pub fn build_from(buffer: &Buffer, math: bool, tab_width: usize, entering: Carry) -> Self {
        let n = buffer.line_count();
        let mut kinds = Vec::with_capacity(n);
        let mut carry = Vec::with_capacity(n);
        let mut cur = entering;
        let tex = buffer.syntax == Syntax::Tex;
        for i in 0..n {
            carry.push(cur.clone());
            let line = buffer.line_text(i);
            let (kind, next) = classify_in(tex, &line, &cur, i == 0, math, tab_width);
            kinds.push(kind);
            promote_table_header(&mut kinds, buffer, i, &cur);
            cur = next;
        }
        BlockCache {
            kinds,
            carry,
            revision: buffer.revision,
            math,
            tab_width,
            tex,
            math_open_at_end: cur.open.in_math(),
            closed_math: Default::default(),
            closed_mermaid: Default::default(),
            generation: next_generation(),
        }
    }

    /// The closed display blocks as last found, or `None` when they have not
    /// been looked for since the kinds last changed.
    #[cfg(test)]
    pub fn closed_math(&self) -> Option<&[std::ops::Range<usize>]> {
        self.closed_math.get().map(Vec::as_slice)
    }

    /// The state entering `line` of `buffer`, classified from the top.
    pub fn carry_before(buffer: &Buffer, line: usize, math: bool, tab_width: usize) -> Carry {
        let mut cur = Carry::default();
        let tex = buffer.syntax == Syntax::Tex;
        for i in 0..line.min(buffer.line_count()) {
            cur = classify_in(tex, &buffer.line_text(i), &cur, i == 0, math, tab_width).1;
        }
        cur
    }

    /// Rescan forward from the edit at `edited`, stopping early once the
    /// recomputed carry matches the cached one. Returns the last line touched.
    ///
    /// Correctness rests on one fact: lines before the edit were not touched,
    /// so the state ENTERING the line the scan resumes at is still valid. An
    /// insertion or deletion shifts every line below it, so the cached entries
    /// are shifted the same way first, at the edit; the early stop compares
    /// only past `edited_last`, where they line up with their own lines again.
    /// (Until 2026-11 a changed line count rescanned to EOF instead: ~7 ms per
    /// `Enter` or `dd` at 100,000 lines.)
    ///
    /// `edited_last` is the highest line the edits touched: the scan never stops
    /// before it, since an edit that kept the line count may have changed
    /// lines below a point where the carry happens to match again.
    pub fn invalidate_from(&mut self, buffer: &Buffer, edited: usize, edited_last: usize) -> usize {
        let n = buffer.line_count();
        let edited = edited.min(n.saturating_sub(1));
        // Resume ONE LINE EARLIER than the edit: a table header is classified
        // by the delimiter row beneath it, so deleting that row has to revisit
        // the header to demote it again. Line 0 resumes from its own entering
        // state like any other line (the scan knows it is the file's head);
        // rebuilding there made every edit to a note's title cost the whole
        // document.
        let start = edited.saturating_sub(1);
        // Whatever the scan changes, the closed blocks are found again.
        self.closed_math.take();
        self.closed_mermaid.take();
        self.generation = next_generation();

        // No valid entering state to resume from — rebuild wholesale. So
        // too when the buffer changed kind under the cache.
        if start >= self.carry.len() || self.tex != (buffer.syntax == Syntax::Tex) {
            *self = Self::build(buffer, self.math, self.tab_width);
            return n.saturating_sub(1);
        }
        // Read before the shift below, which may move entries at `start`
        // when the edit is on line 0.
        let mut cur = self.carry[start].clone();

        // Lines past `edited_last` are as they were (`Buffer::take_dirty`), so
        // shifting the entries at `edited` — inside what the scan revisits —
        // puts each of them back beside its own line. An added count that
        // does not fit inside the edited lines means the bracket is not what
        // it claims, and then nothing is compared: the scan runs to the end.
        // A removal has no such check to make: any bracket can hold what is
        // left of the removed lines (one line, after a join), so it rests on
        // `take_dirty`'s bracket, as an edit that keeps the count always has.
        let old_n = self.kinds.len().min(self.carry.len());
        let can_early_stop = match n.cmp(&old_n) {
            std::cmp::Ordering::Equal => true,
            std::cmp::Ordering::Greater => {
                let added = n - old_n;
                let fits = edited + added <= edited_last + 1 && edited <= old_n;
                if fits {
                    self.kinds.splice(edited..edited, std::iter::repeat_n(BlockKind::Paragraph, added));
                    self.carry.splice(edited..edited, std::iter::repeat_n(Carry::default(), added));
                }
                fits
            }
            std::cmp::Ordering::Less => {
                // `edited < n`, so the drain stays inside the old entries.
                let removed = old_n - n;
                self.kinds.drain(edited..edited + removed);
                self.carry.drain(edited..edited + removed);
                true
            }
        };

        self.kinds.resize(n, BlockKind::Paragraph);
        self.carry.resize(n, Carry::default());

        let mut last = start;
        let mut i = start;
        while i < n {
            let old_next = if i + 1 < n {
                Some(self.carry[i + 1].clone())
            } else {
                None
            };
            self.carry[i] = cur.clone();
            let line = buffer.line_text(i);
            let (kind, next) = classify_in(self.tex, &line, &cur, i == 0, self.math, self.tab_width);
            self.kinds[i] = kind;
            promote_table_header(&mut self.kinds, buffer, i, &cur);
            last = i;

            // Past the edit and the state leaving this line matches what the
            // next line already expected: everything below is unaffected.
            //
            // Not before the last edited line either: an edit that kept the
            // line count (a swap of two blocks, an indent) changed lines below
            // a point where the carry can happen to match again.
            //
            // And `i >= edited`, never the resumed line before it: that line was
            // NOT edited, so its carry is unchanged by construction and the
            // scan would stop before it ever reclassified the edit. Typing
            // `- ` in front of a paragraph left the line a paragraph until the
            // file was reloaded.
            //
            // Not above a table's delimiter row, though: `classify` just made
            // this line a paragraph, and only the delimiter row's own pass
            // promotes it back to the table's header. Stopping here left an
            // edited header row unstyled until something rescanned the table.
            let opens_table = i + 1 < n
                && self.kinds[i + 1] == BlockKind::Table
                && self.carry[i + 1].open != Open::InTable;
            if can_early_stop && i >= edited.max(edited_last) && !opens_table {
                if let Some(old) = old_next {
                    if next == old {
                        break;
                    }
                }
            }
            // Leaving the last line: the state no entry holds. A scan that
            // stops earlier left the lines below as they were, so it too.
            if i + 1 == n {
                self.math_open_at_end = next.open.in_math();
            }
            cur = next;
            i += 1;
        }
        if n == 0 {
            self.math_open_at_end = false;
        }
        self.revision = buffer.revision;
        last
    }
}

/// Whether a line of a display block ends it: it ends with a `$$` whose
/// first `$` is not escaped (`x = \$$` is a dollar sign and a lone `$`).
fn closes_math(trimmed: &str) -> bool {
    let chars: Vec<char> = trimmed.chars().collect();
    chars.len() >= 2
        && chars.ends_with(&['$', '$'])
        && !crate::render::markdown::inline::is_escaped(&chars, chars.len() - 2)
}

/// Byte offset of the first unescaped `$$` in `s`.
fn find_math_close(s: &str) -> Option<usize> {
    let chars: Vec<char> = s.chars().collect();
    let at = (0..chars.len().saturating_sub(1)).find(|&k| {
        chars[k] == '$' && chars[k + 1] == '$' && !crate::render::markdown::inline::is_escaped(&chars, k)
    })?;
    Some(chars[..at].iter().map(|c| c.len_utf8()).sum())
}

/// Classify one line given the carry state entering it.
/// Returns its kind and the carry state leaving it.
///
/// `math` is `[markdown] math`. Off, a `$$` line is the prose it was before
/// math existed: it never opens a block, so the lines under it classify
/// exactly as they would without the feature.
///
/// `tab_width` is how many columns a tab in the indent counts (`indent_cols`):
/// the editor's `tab_width`, or `COMMONMARK_TAB` for export.
pub fn classify(line: &str, carry: &Carry, is_file_head: bool, math: bool, tab_width: usize) -> (BlockKind, Carry) {
    // Inside a fence, front matter or math block the line is text, not
    // structure: the items around it stay as they are.
    if !matches!(carry.open, Open::None | Open::InTable | Open::Tex(_)) {
        let (kind, open) = classify_block(line, &carry.open, 0, is_file_head, math, tab_width);
        let items = carry.items.after_line(&kind);
        return (kind, Carry { open, items });
    }
    let indent = indent_cols(line, tab_width);
    let kept = carry.items.kept(indent);
    let (kind, open) = classify_block(line, &carry.open, carry.items.base(kept), is_file_head, math, tab_width);
    let items = carry.items.next(line, indent, kept, &kind, tab_width);
    (kind, Carry { open, items })
}

/// [`classify`] for a buffer of either kind: a TeX buffer's (`tex`) lines
/// carry no Markdown structure, so each is blank, a paragraph or a line of a
/// TeX display math block. That one rule is what turns off, in `.tex`,
/// everything that reads the classification: list continuation and list
/// verbs, headings and their folds, fences, tables, quotes, front matter,
/// `$$` blocks and Mermaid previews.
///
/// What a TeX line does carry is the highlighter's state
/// ([`crate::render::tex::next_cont`]): an open display math region, math or
/// verbatim environment, as [`Open::Tex`]. The rescan in
/// [`BlockCache::invalidate_from`] then stops where that state settles, as it
/// does for a fence's lexer state.
///
/// A TeX display block (`local/tex-spec.md`, phase 2) is that same state
/// read once more: every line entered inside a region [`tex_draws`] is a
/// [`BlockKind::MathBlock`], and so is the line that opens one, when its
/// opener (`$$`, `\[`, `\begin{equation}`, …) starts the line after blanks
/// and is what the highlighter says the line leaves open, or closes there
/// with nothing but blanks or a comment after it (`\[ x \]`). A region
/// opened mid-line (`see \[`) leaves its lines math but opens no block, so
/// `render::hidden::math_blocks` finds none there and they stay raw. The
/// closer is the opener's own: `\]` closes `\[`, never `$$`, because the
/// highlighter's state says which.
pub fn classify_in(
    tex: bool,
    line: &str,
    carry: &Carry,
    is_file_head: bool,
    math: bool,
    tab_width: usize,
) -> (BlockKind, Carry) {
    if !tex {
        return classify(line, carry, is_file_head, math, tab_width);
    }
    use crate::render::tex::{next_cont, TexCont};
    let entering = match carry.open {
        Open::Tex(cont) => cont,
        _ => TexCont::None,
    };
    let next = next_cont(line, entering);
    let kind = if tex_draws(entering) || (entering == TexCont::None && tex_opens_block(line, next)) {
        BlockKind::MathBlock
    } else if line.trim().is_empty() {
        BlockKind::Blank
    } else {
        BlockKind::Paragraph
    };
    match next {
        TexCont::None => (kind, Carry::default()),
        open => (kind, Carry::from(Open::Tex(open))),
    }
}

/// The math environments a TeX buffer draws as display blocks. The rest of
/// the highlighter's math environments (`multline`, `flalign`, `alignat`,
/// `eqnarray`, `math`) stay raw: the layout has no form for them.
pub(crate) const TEX_DRAWN_ENVS: &[&str] =
    &["equation", "equation*", "align", "align*", "gather", "gather*", "displaymath"];

/// Whether the lines of the TeX region `cont` are a display math block's:
/// `$$…$$`, `\[…\]` and the environments in [`TEX_DRAWN_ENVS`].
pub fn tex_draws(cont: crate::render::tex::TexCont) -> bool {
    use crate::render::tex::TexCont;
    match cont {
        TexCont::DisplayDollars | TexCont::DisplayBracket => true,
        _ => cont.math_env().is_some_and(|e| TEX_DRAWN_ENVS.contains(&e)),
    }
}

/// A TeX display opener at the start of a line, after blanks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TexOpener {
    Dollars,
    Bracket,
    /// `\begin{name}`, `name` one of [`TEX_DRAWN_ENVS`].
    Env(&'static str),
}

impl TexOpener {
    /// The opener after leading blanks, and its byte length.
    pub(crate) fn of(line: &str) -> Option<(Self, usize)> {
        let t = line.trim_start_matches([' ', '\t']);
        if t.starts_with("$$") {
            return Some((TexOpener::Dollars, 2));
        }
        if t.starts_with("\\[") {
            return Some((TexOpener::Bracket, 2));
        }
        let arg = t.strip_prefix("\\begin")?;
        let (range, past) = crate::render::tex::env_arg(arg.as_bytes(), 0)?;
        let name = &arg[range];
        let env = TEX_DRAWN_ENVS.iter().copied().find(|e| *e == name)?;
        Some((TexOpener::Env(env), "\\begin".len() + past))
    }

    /// Whether `cont` is the region this opener opens.
    fn opens(self, cont: crate::render::tex::TexCont) -> bool {
        use crate::render::tex::TexCont;
        match self {
            TexOpener::Dollars => cont == TexCont::DisplayDollars,
            TexOpener::Bracket => cont == TexCont::DisplayBracket,
            TexOpener::Env(name) => cont.math_env() == Some(name),
        }
    }
}

/// Whether a TeX line entered in body text, leaving the highlighter in
/// `next`, opens a display block: it starts with an opener, and either the
/// region it opens is still open leaving it, or it closes on this line with
/// only blanks or a `%` comment after the closer.
fn tex_opens_block(line: &str, next: crate::render::tex::TexCont) -> bool {
    use crate::render::tex::{scan, Class, TexCont};
    let Some((opener, _)) = TexOpener::of(line) else { return false };
    if next != TexCont::None {
        return opener.opens(next);
    }
    // Closed on this line: the math token the opener starts runs to its
    // closer, and what follows must not be text.
    let lead = line.chars().take_while(|c| *c == ' ' || *c == '\t').count();
    let (scanned, _) = scan(line, TexCont::None);
    let Some(math) = scanned.tokens.iter().find(|t| t.range.start == lead && t.class == Class::Math) else {
        return false;
    };
    let rest: String = line.chars().skip(math.range.end).collect();
    let rest = rest.trim();
    rest.is_empty() || rest.starts_with('%')
}

/// `classify` for one line, given the block it is inside and the column
/// `base` its indent counts from (the text column of the list item it is in,
/// else 0).
fn classify_block(
    line: &str,
    carry: &Open,
    base: usize,
    is_file_head: bool,
    math: bool,
    tab_width: usize,
) -> (BlockKind, Open) {
    // Multi-line constructs win over anything their body might resemble.
    match carry {
        Open::InFrontMatter => {
            let leaving = if closes_front_matter(line) {
                Open::None
            } else {
                Open::InFrontMatter
            };
            return (BlockKind::FrontMatter, leaving);
        }
        Open::InFence { fence, lang, cont, base } => {
            if closer_cols(line, tab_width) < usize::from(*base) + 4 && closes_fence(line, fence) {
                return (BlockKind::FenceClose, Open::None);
            }
            // The body is lexed HERE, in the pass that already walks every line
            // and already caches its result, so the styler below never has to
            // scan from the top of the block to learn what state a line is in.
            // The tokens are thrown away; only the state leaving the line
            // crosses the boundary.
            let next = match lang {
                Some(lang) => code::scan(line, *lang, *cont, &mut Vec::new()),
                None => Cont::None,
            };
            return (
                BlockKind::FenceBody { lang: *lang, cont: *cont },
                Open::InFence { fence: fence.clone(), lang: *lang, cont: next, base: *base },
            );
        }
        // A table runs until a line with no cell separator in it.
        Open::InTable => {
            if has_cell_separator(line) {
                return (BlockKind::Table, Open::InTable);
            }
        }
        Open::InMath => {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                // An unclosed $$ is bounded by a blank line so a stray $$
                // does not turn the entire rest of the file into math.
                return (BlockKind::Blank, Open::None);
            }
            if closes_math(trimmed) {
                return (BlockKind::MathBlock, Open::None);
            }
            return (BlockKind::MathBlock, Open::InMath);
        }
        Open::None | Open::Tex(_) => {}
    }

    // Leading whitespace: 4+ columns past `base` is (CommonMark) indented
    // code, which this ruleset has no block kind for — such lines simply stay
    // Paragraph.
    let indent = indent_cols(line, tab_width);
    let shallow = indent < base + 4;

    if math && shallow {
        if let Some(after) = line.trim_start().strip_prefix("$$") {
            match find_math_close(after) {
                // `$$x$$` alone on its line is a one-line block.
                Some(p) if after[p + 2..].trim().is_empty() => {
                    return (BlockKind::MathBlock, Open::None);
                }
                // `$$x$$ more text` is a paragraph that holds display math,
                // as in Pandoc; the inline scanner picks out the `$$…$$`.
                Some(_) => {}
                // No closing `$$` yet: the block runs on below.
                None => return (BlockKind::MathBlock, Open::InMath),
            }
        }
    }

    if let Some(fence) = fence_opener(line).filter(|_| shallow) {
        let info = line.trim_start()[fence.len()..].trim().to_string();
        let lang = Lang::from_info(&info);
        return (
            BlockKind::FenceOpen(info),
            Open::InFence { fence, lang, cont: Cont::None, base: base.min(usize::from(u16::MAX)) as u16 },
        );
    }

    if is_file_head && line.trim_end() == "---" {
        return (BlockKind::FrontMatter, Open::InFrontMatter);
    }

    let body = line.trim();
    if body.is_empty() {
        return (BlockKind::Blank, Open::None);
    }

    // `|---|:--:|` — the delimiter row is what makes the lines around it a
    // table. The header ABOVE it is upgraded by `BlockCache`, which is the only
    // place that can see backwards.
    if is_table_delimiter(body) {
        return (BlockKind::Table, Open::InTable);
    }

    // Headings and rules anchor the left margin (or the text column of the
    // item they are in): 4+ columns of indent past it (which a richer ruleset
    // would read as indented code) demotes them to prose.
    if shallow {
        // Thematic break before list: `* * *` and `- - -` are rules, not items.
        if is_thematic_break(body) {
            return (BlockKind::Rule, Open::None);
        }
        if let Some(level) = atx_heading_level(line.trim_start()) {
            return (BlockKind::Heading(level), Open::None);
        }
    }

    // Lists and quotes nest, so their indentation is meaningful rather than
    // disqualifying — depth is exactly what we want to keep.
    if line.trim_start().starts_with('>') {
        return (BlockKind::Quote(quote_depth(line.trim_start())), Open::None);
    }
    if let Some((marker, checked)) = list_marker(line.trim_start()) {
        return (
            BlockKind::ListItem {
                depth: indent.min(u8::MAX as usize) as u8,
                marker,
                checked,
            },
            Open::None,
        );
    }

    (BlockKind::Paragraph, Open::None)
}

/// The tab width export reads a document with: CommonMark's tab stop, which
/// is also what pandoc and every other Markdown tool assume.
pub const COMMONMARK_TAB: usize = 4;

/// Leading whitespace in columns, a tab counting as `tab_width` columns
/// wherever it falls. This is the one measure of indent: the classifier
/// (item nesting, `ListItem::depth`, the 4-column code threshold), `Lists`
/// and the indent guides all count with it, so they agree on which item a
/// line is in. Drawing does not: on screen a tab reaches its stop
/// (`layout::cell_width_at`), which is the same for a tab-only indent.
///
/// A fixed width, not the next tab stop as CommonMark counts: `>` puts its
/// spaces in front of the indent already there, and with tab stops spaces in
/// front of a tab would vanish into it. The two agree whenever each tab
/// starts at a multiple of `tab_width`: a tab-only indent, or tabs then
/// spaces. Spaces then a tab can differ; `Lists::realign` leaves such lines
/// as they are.
pub fn indent_cols(line: &str, tab_width: usize) -> usize {
    let tab = tab_width.max(1);
    line.chars()
        .map_while(|c| match c {
            ' ' => Some(1),
            '\t' => Some(tab),
            _ => None,
        })
        .sum()
}

/// The column a line's text starts at, with CommonMark's tab stops: a tab
/// goes on to the next multiple of [`COMMONMARK_TAB`] from the line start,
/// so `"  \t"` is column 4, not `2 + 4`. What a fence closer's indent is
/// checked with (`closer_cols`), by the editor and export alike.
pub(crate) fn tab_stop_cols(line: &str) -> usize {
    let mut col = 0;
    for c in line.chars() {
        match c {
            ' ' => col += 1,
            '\t' => col += COMMONMARK_TAB - col % COMMONMARK_TAB,
            _ => break,
        }
    }
    col
}

/// The indent a fence closer is checked with: CommonMark's tab stops
/// ([`tab_stop_cols`]), or [`indent_cols`] when that is less. The opener's
/// test uses `indent_cols`, so with `tab_width` below 4 a `` \t``` `` opens a
/// fence at top level; the same line has to close it again. At `tab_width`
/// 4 or more `indent_cols` is never less, and this is the tab-stop measure.
fn closer_cols(line: &str, tab_width: usize) -> usize {
    tab_stop_cols(line).min(indent_cols(line, tab_width))
}

/// The number of leading space and tab chars: what to remove to take a
/// line's indent off. Not a column count; `indent_cols` is that.
pub(crate) fn leading_ws_chars(line: &str) -> usize {
    line.chars().take_while(|c| *c == ' ' || *c == '\t').count()
}

/// A run of >=3 backticks or tildes at the line start opens a fence (the
/// caller checks the indent). Returns the delimiter run, e.g. `"```"`. A
/// backtick fence's info string may not itself contain a backtick.
fn fence_opener(line: &str) -> Option<String> {
    let s = line.trim_start();
    let ch = s.chars().next()?;
    if ch != '`' && ch != '~' {
        return None;
    }
    let run = s.chars().take_while(|c| *c == ch).count();
    if run < 3 {
        return None;
    }
    if ch == '`' && s[run..].contains('`') {
        return None;
    }
    Some(std::iter::repeat_n(ch, run).collect())
}

/// A closing fence is a line of only the opener's fence character, at least as
/// long as the opener, with no trailing info string.
fn closes_fence(line: &str, open: &str) -> bool {
    let ch = match open.chars().next() {
        Some(c) => c,
        None => return false,
    };
    let s = line.trim();
    !s.is_empty()
        && s.chars().all(|c| c == ch)
        && s.chars().count() >= open.chars().count()
}

/// YAML front matter closes on a line of `---` or `...`.
fn closes_front_matter(line: &str) -> bool {
    matches!(line.trim_end(), "---" | "...")
}

/// `# ` .. `###### ` — 1..=6 hashes followed by a space or end of line.
fn atx_heading_level(s: &str) -> Option<u8> {
    let hashes = s.chars().take_while(|c| *c == '#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    match s[hashes..].chars().next() {
        None => Some(hashes as u8),
        Some(' ') | Some('\t') => Some(hashes as u8),
        _ => None,
    }
}

/// A table's header row sits ABOVE the delimiter row that identifies it, and
/// `classify` only ever looks forward. So when line `i` turns out to open a
/// table, the line before it is upgraded here — the one place with the whole
/// sequence in hand.
fn promote_table_header(kinds: &mut [BlockKind], buffer: &Buffer, i: usize, entering: &Carry) {
    if i == 0 || kinds[i] != BlockKind::Table || entering.open == Open::InTable {
        return;
    }
    if has_cell_separator(&buffer.line_text(i - 1)) {
        kinds[i - 1] = BlockKind::Table;
    }
}

/// An unescaped `|` — what makes a line a table row, given a delimiter row
/// above it.
///
/// `pub` because HTML export has to promote a table header exactly the way
/// `promote_table_header` does: `classify` only looks forward, so anything
/// walking a document line by line inherits the same blind spot.
pub fn has_cell_separator(line: &str) -> bool {
    let mut escaped = false;
    for c in line.chars() {
        match c {
            '\\' => escaped = !escaped,
            '|' if !escaped => return true,
            _ => escaped = false,
        }
    }
    false
}

/// A GFM table delimiter row: `|---|:--:|`, i.e. only `- : | ` and at least one
/// of each of `-` and `|`.
fn is_table_delimiter(body: &str) -> bool {
    let mut dashes = false;
    let mut bars = false;
    for c in body.chars() {
        match c {
            '-' => dashes = true,
            '|' => bars = true,
            ':' | ' ' | '\t' => {}
            _ => return false,
        }
    }
    dashes && bars
}

/// `>=3` of the same char among `- * _`, with only spaces between.
fn is_thematic_break(body: &str) -> bool {
    let mut ch = None;
    let mut count = 0;
    for c in body.chars() {
        match c {
            ' ' | '\t' => {}
            '-' | '*' | '_' => {
                match ch {
                    Some(x) if x != c => return false,
                    _ => {}
                }
                ch = Some(c);
                count += 1;
            }
            _ => return false,
        }
    }
    count >= 3
}

/// Number of leading `>` markers, each allowed one trailing space.
fn quote_depth(s: &str) -> u8 {
    let mut depth = 0u8;
    let mut chars = s.chars().peekable();
    loop {
        match chars.peek() {
            Some('>') => {
                chars.next();
                depth = depth.saturating_add(1);
                if chars.peek() == Some(&' ') {
                    chars.next();
                }
            }
            Some(' ') => {
                chars.next();
            }
            _ => break,
        }
    }
    depth
}

/// A list marker at the start of the (indent-stripped) line: `- `, `* `, `+ `,
/// or an ordered `N.`/`N)`. Detects an optional task checkbox after the marker.
fn list_marker(s: &str) -> Option<(Marker, Option<bool>)> {
    let mut chars = s.chars();
    let first = chars.next()?;

    let (marker, rest_at) = match first {
        '-' => (Marker::Dash, 1),
        '*' => (Marker::Star, 1),
        '+' => (Marker::Plus, 1),
        d if d.is_ascii_digit() => {
            let digits = s.chars().take_while(|c| c.is_ascii_digit()).count();
            let delim = s.chars().nth(digits);
            if !matches!(delim, Some('.') | Some(')')) {
                return None;
            }
            (Marker::Ordered, digits + 1)
        }
        _ => return None,
    };

    // The marker must be followed by a space (or be the whole line: `- `).
    match s.chars().nth(rest_at) {
        None => return Some((marker, None)),
        Some(' ') | Some('\t') => {}
        _ => return None,
    }

    let after: String = s.chars().skip(rest_at + 1).collect();
    let checked = task_checkbox(&after);
    Some((marker, checked))
}

/// `[ ] ` -> `Some(false)`, `[x] `/`[X] ` -> `Some(true)`, else `None`.
fn task_checkbox(after_marker: &str) -> Option<bool> {
    let mut chars = after_marker.chars();
    if chars.next()? != '[' {
        return None;
    }
    let inner = chars.next()?;
    if chars.next()? != ']' {
        return None;
    }
    // Must be followed by a space or end the line.
    match chars.next() {
        None | Some(' ') | Some('\t') => {}
        _ => return None,
    }
    match inner {
        ' ' => Some(false),
        'x' | 'X' => Some(true),
        _ => None,
    }
}


impl BlockKind {
    /// Inline scanning is suppressed inside fenced code and front matter.
    pub fn allows_inline(&self) -> bool {
        !matches!(
            self,
            BlockKind::FenceOpen(_)
                | BlockKind::FenceBody { .. }
                | BlockKind::FenceClose
                | BlockKind::FrontMatter
                // A table's columns are aligned by its author, in the source.
                // Concealing markers inside a cell would pull the pipes out of
                // line, so table rows stay 1:1 like code does.
                | BlockKind::Table
                // A math block renders formulas; Markdown inline styling (*, _)
                // must not interfere with mathematical subscripts or asterisks.
                | BlockKind::MathBlock
        )
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::buffer::Buffer;
    use crate::text::cursor::Cursor;

    /// Classify a standalone line with no carry, not at file head.
    fn kind(line: &str) -> BlockKind {
        classify(line, &Carry::default(), false, true, 4).0
    }

    fn buf(text: &str) -> Buffer {
        let mut b = Buffer::empty();
        b.insert_exact(Cursor::new(0, 0), text);
        b
    }

    /// A table is identified by its delimiter row, and the header ABOVE it is
    /// promoted retroactively — the one backwards-looking rule in the scanner.
    #[test]
    fn tables_classify_header_delimiter_and_body() {
        let b = buf("intro\n| a | b |\n|---|---|\n| 1 | 2 |\n\nafter\n");
        let cache = BlockCache::build(&b, true, 4);
        assert_eq!(cache.kinds[0], BlockKind::Paragraph, "prose above is untouched");
        assert_eq!(cache.kinds[1], BlockKind::Table, "header row promoted");
        assert_eq!(cache.kinds[2], BlockKind::Table, "delimiter row");
        assert_eq!(cache.kinds[3], BlockKind::Table, "body row");
        assert_eq!(cache.kinds[4], BlockKind::Blank, "a blank line ends the table");
        assert_eq!(cache.kinds[5], BlockKind::Paragraph);
    }

    /// `---` on its own is still a rule, not a table delimiter.
    #[test]
    fn a_rule_is_not_a_table_delimiter() {
        assert_eq!(kind("---"), BlockKind::Rule);
        assert_eq!(kind("| --- | --- |"), BlockKind::Table);
    }

    /// Editing the header row in place keeps it the table's header: the
    /// rescan has to reach the delimiter row below, which promotes it.
    #[test]
    fn editing_the_header_row_keeps_it_a_header() {
        let mut b = buf("intro\n\n| a | b |\n|---|---|\n| 1 | 2 |\n");
        let mut cache = BlockCache::build(&b, true, 4);
        assert_eq!(cache.kinds[2], BlockKind::Table);

        b.insert_str(Cursor::new(2, 3), "x");
        cache.invalidate_from(&b, 2, 2);
        assert_eq!(cache.kinds[2], BlockKind::Table, "header row stays a header");
        assert_eq!(cache.kinds, BlockCache::build(&b, true, 4).kinds);
    }

    /// Two lines swapped, same line count: the carry matches again right
    /// after the first, so only the edited range keeps the scan going to the
    /// second.
    #[test]
    fn a_swap_rescans_to_its_last_line() {
        let mut b = buf("intro\n\n- a\n    more\n- b\n");
        let mut cache = BlockCache::build(&b, true, 4);
        let from = b.rope.line_to_char(3);
        let to = b.rope.line_to_char(5);
        b.delete_chars(from, to);
        b.insert_str(Cursor::new(3, 0), "- b\n    more\n");
        let mut stale = BlockCache::build(&buf("intro\n\n- a\n    more\n- b\n"), true, 4);
        stale.invalidate_from(&b, 3, 3);
        cache.invalidate_from(&b, 3, 4);
        assert_eq!(cache.kinds, BlockCache::build(&b, true, 4).kinds);
        assert_ne!(stale.kinds, cache.kinds, "stopping at the first line misses the second");
    }

    /// Removing the delimiter row must demote the header again. This is why
    /// `refresh_blocks` rescans from one line before the edit.
    #[test]
    fn deleting_the_delimiter_row_demotes_the_header() {
        let mut b = buf("| a | b |\n|---|---|\n| 1 | 2 |\n");
        let mut cache = BlockCache::build(&b, true, 4);
        assert_eq!(cache.kinds[0], BlockKind::Table);

        let start = b.rope.line_to_char(1);
        let end = b.rope.line_to_char(2);
        b.delete_chars(start, end);
        cache.invalidate_from(&b, 0, 0);
        assert_eq!(cache.kinds, BlockCache::build(&b, true, 4).kinds);
        assert_eq!(cache.kinds[0], BlockKind::Paragraph, "no delimiter, no table");
    }

    #[test]
    fn headings() {
        assert_eq!(kind("# Title"), BlockKind::Heading(1));
        assert_eq!(kind("###### deep"), BlockKind::Heading(6));
        assert_eq!(kind("#"), BlockKind::Heading(1));
        // Seven hashes is not a heading; no space after hashes is not either.
        assert_eq!(kind("####### too deep"), BlockKind::Paragraph);
        assert_eq!(kind("#no-space"), BlockKind::Paragraph);
    }

    #[test]
    fn lists_and_tasks() {
        assert!(matches!(
            kind("- item"),
            BlockKind::ListItem { marker: Marker::Dash, checked: None, .. }
        ));
        assert!(matches!(
            kind("* item"),
            BlockKind::ListItem { marker: Marker::Star, .. }
        ));
        assert!(matches!(
            kind("1. item"),
            BlockKind::ListItem { marker: Marker::Ordered, .. }
        ));
        assert!(matches!(
            kind("12) item"),
            BlockKind::ListItem { marker: Marker::Ordered, .. }
        ));
        assert!(matches!(
            kind("- [ ] todo"),
            BlockKind::ListItem { checked: Some(false), .. }
        ));
        assert!(matches!(
            kind("- [x] done"),
            BlockKind::ListItem { checked: Some(true), .. }
        ));
        // Nested item carries its indentation as depth.
        assert!(matches!(
            kind("    - deep"),
            BlockKind::ListItem { depth: 4, .. }
        ));
    }

    #[test]
    fn rules_beat_lists() {
        assert_eq!(kind("---"), BlockKind::Rule);
        assert_eq!(kind("***"), BlockKind::Rule);
        assert_eq!(kind("___"), BlockKind::Rule);
        assert_eq!(kind("- - -"), BlockKind::Rule);
        assert_eq!(kind("* * *"), BlockKind::Rule);
        // Mixed markers are not a rule.
        assert_eq!(kind("-*-"), BlockKind::Paragraph);
    }

    #[test]
    fn quotes() {
        assert_eq!(kind("> a"), BlockKind::Quote(1));
        assert_eq!(kind(">> a"), BlockKind::Quote(2));
        assert_eq!(kind("> > a"), BlockKind::Quote(2));
    }

    #[test]
    fn blank_and_paragraph() {
        assert_eq!(kind(""), BlockKind::Blank);
        assert_eq!(kind("   "), BlockKind::Blank);
        assert_eq!(kind("just prose"), BlockKind::Paragraph);
        // 4-space indent is not a heading/list here — falls through to prose.
        assert_eq!(kind("    # not a heading"), BlockKind::Paragraph);
    }

    /// A closing fence may be indented up to three columns past the column
    /// the opener counted from, as in CommonMark; four or more make it a body
    /// line, and the fence runs on.
    #[test]
    fn an_over_indented_closer_is_body() {
        let c = BlockCache::build(&buf("~~~mermaid\ngraph TD\n    ~~~\nafter\n"), true, 4);
        assert!(matches!(c.kinds[2], BlockKind::FenceBody { .. }));
        assert!(matches!(c.kinds[3], BlockKind::FenceBody { .. }));
        let c = BlockCache::build(&buf("```\nx\n   ```\nafter\n"), true, 4);
        assert_eq!(c.kinds[2], BlockKind::FenceClose);
        assert_eq!(c.kinds[3], BlockKind::Paragraph);
        let c = BlockCache::build(&buf("```\nx\n\t```\n"), true, 4);
        assert!(matches!(c.kinds[2], BlockKind::FenceBody { .. }), "a tab is four columns");
        // Inside an item, measured from the item's text column.
        let c = BlockCache::build(&buf("10. item\n    ```\n    x\n       ```\n    ```\n"), true, 4);
        assert!(matches!(c.kinds[1], BlockKind::FenceOpen(_)));
        assert_eq!(c.kinds[3], BlockKind::FenceClose, "three past the text column");
        let c = BlockCache::build(&buf("10. item\n    ```\n    x\n        ```\n    ```\n"), true, 4);
        assert!(matches!(c.kinds[3], BlockKind::FenceBody { .. }), "four past it");
        assert_eq!(c.kinds[4], BlockKind::FenceClose);
    }

    /// The closer's indent is measured with CommonMark's tab stops (a tab
    /// goes on to the next multiple of 4), not as `tab_width` columns added
    /// on: two spaces and a tab is column 4, which under an item whose text
    /// is at column 2 or 4 is shallow enough to close. Plain code fences in
    /// lists, the editor and export alike.
    #[test]
    fn a_closer_indented_with_spaces_then_a_tab_counts_tab_stops() {
        for tab in [1, 2, 3, 4, 8] {
            for (text, close) in [
                ("- item\n  ```rust\n    let x = 1;\n  \t```\nafter\n", 3),
                ("1.  item\n    ```rust\n    x\n  \t```\nafter\n", 3),
                ("- a\n  - b\n    ```rust\n    x\n  \t```\nafter\n", 4),
                ("```rust\nx\n  \t```\n```\n", 2),
            ] {
                let c = BlockCache::build(&buf(text), true, tab);
                // At top level `"  \t"` is column 4 by tab stops, and
                // `2 + tab` by `tab_width`: under 4 only at tab 1.
                let want = text.contains("- ") || text.starts_with("1.") || tab == 1;
                if want {
                    assert_eq!(c.kinds[close], BlockKind::FenceClose, "tab {tab}: {text:?}");
                    // After the top-level case's closer, its last line opens a fence.
                    let after = if text.starts_with("```") { BlockKind::FenceOpen(String::new()) } else { BlockKind::Paragraph };
                    assert_eq!(c.kinds[close + 1], after, "tab {tab}: {text:?}");
                } else {
                    // No item: column 4 is four past 0, a body line.
                    assert!(matches!(c.kinds[close], BlockKind::FenceBody { .. }), "{text:?}");
                    assert_eq!(c.kinds[close + 1], BlockKind::FenceClose);
                }
            }
        }
        // A tab after a space stops at 4 as well: ` \t` is column 4.
        assert_eq!(tab_stop_cols(" \t```"), 4);
        assert_eq!(tab_stop_cols("  \t```"), 4);
        assert_eq!(tab_stop_cols("\t  ```"), 6);
        assert_eq!(tab_stop_cols("\t\t```"), 8);
        // A fence opened and closed by `` \t``` `` closes at every tab width:
        // below 4 the opener is shallow by `tab_width`, and so is the closer.
        for tab in [1, 2, 3, 4, 8] {
            let c = BlockCache::build(&buf("# T\n\n\t```rust\n\tlet x = 1;\n\t```\n\nafter\n"), true, tab);
            if tab < 4 {
                assert_eq!(c.kinds[2], BlockKind::FenceOpen("rust".into()), "tab {tab}");
                assert_eq!(c.kinds[4], BlockKind::FenceClose, "tab {tab}");
            } else {
                assert_eq!(c.kinds[2], BlockKind::Paragraph, "tab {tab}");
            }
            assert_eq!(c.kinds[6], BlockKind::Paragraph, "tab {tab}");
        }
        // Export classifies the same way: the prose after the closer is prose.
        let html = crate::export::html::render(
            "- item\n  ```rust\n  let x = 1;\n  \t```\n\nafter **bold**\n",
            "t",
            &crate::export::html::Page::default(),
        );
        assert!(html.contains("<strong>bold</strong>"), "{html}");
    }

    #[test]
    fn fenced_code_spans_lines() {
        let b = buf("```rust\nlet x = 1;\n```\nafter\n");
        let cache = BlockCache::build(&b, true, 4);
        assert_eq!(cache.kinds[0], BlockKind::FenceOpen("rust".into()));
        assert!(matches!(cache.kinds[1], BlockKind::FenceBody { .. }));
        assert_eq!(cache.kinds[2], BlockKind::FenceClose);
        assert_eq!(cache.kinds[3], BlockKind::Paragraph);
        // A `#` inside the fence is body, not a heading.
        let b2 = buf("```\n# not a heading\n```\n");
        let c2 = BlockCache::build(&b2, true, 4);
        assert!(matches!(c2.kinds[1], BlockKind::FenceBody { .. }));
    }

    #[test]
    fn front_matter_only_at_head() {
        let b = buf("---\ntitle: x\n---\n# Real heading\n");
        let cache = BlockCache::build(&b, true, 4);
        assert_eq!(cache.kinds[0], BlockKind::FrontMatter);
        assert_eq!(cache.kinds[1], BlockKind::FrontMatter);
        assert_eq!(cache.kinds[2], BlockKind::FrontMatter);
        assert_eq!(cache.kinds[3], BlockKind::Heading(1));
    }

    #[test]
    fn incremental_invalidation_matches_full_rebuild() {
        let mut b = buf("# Title\n\nsome prose\n- a list\n> a quote\n");
        let mut cache = BlockCache::build(&b, true, 4);

        // Edit line 2: turn prose into a heading.
        b.insert_str(Cursor::new(2, 0), "## ");
        cache.invalidate_from(&b, 2, 2);

        let fresh = BlockCache::build(&b, true, 4);
        assert_eq!(cache.kinds, fresh.kinds);
        assert_eq!(cache.carry, fresh.carry);
        assert_eq!(cache.kinds[2], BlockKind::Heading(2));
    }

    /// The rescan resumes one line ABOVE the edit (for table headers), and that
    /// line is unedited — so its carry always matches what the line below
    /// expected. Stopping there left the EDITED line with its old kind, and
    /// nothing recovered it short of reloading the file: markup typed into an
    /// existing paragraph never took effect.
    #[test]
    fn an_edit_is_reclassified_even_when_the_line_above_is_unchanged() {
        let mut b = buf("intro\n\nplain para\n\ntail\n");
        let mut cache = BlockCache::build(&b, true, 4);
        assert_eq!(cache.kinds[2], BlockKind::Paragraph);

        b.insert_str(Cursor::new(2, 0), "- ");
        cache.invalidate_from(&b, 2, 2);

        assert!(
            matches!(cache.kinds[2], BlockKind::ListItem { .. }),
            "typing `- ` makes the line a list item: {:?}",
            cache.kinds[2]
        );
        assert_eq!(cache.kinds, BlockCache::build(&b, true, 4).kinds);
    }

    #[test]
    fn incremental_invalidation_across_a_fence_edit() {
        // Opening a fence must reclassify the lines below it.
        let mut b = buf("prose\ncode line\nmore\n");
        let mut cache = BlockCache::build(&b, true, 4);
        assert_eq!(cache.kinds[1], BlockKind::Paragraph);

        b.insert_exact(Cursor::new(0, 0), "```\n");
        // Rescan from the edited first line.
        cache.invalidate_from(&b, 0, 0);

        let fresh = BlockCache::build(&b, true, 4);
        assert_eq!(cache.kinds, fresh.kinds);
        assert_eq!(cache.kinds[0], BlockKind::FenceOpen(String::new()));
        assert!(matches!(cache.kinds[1], BlockKind::FenceBody { .. }));
    }

    #[test]
    fn multiline_math_blocks_classify_across_lines() {
        let b = buf("$$\n\\nabla \\times \\vec{F}\n$$\nprose\n");
        let cache = BlockCache::build(&b, true, 4);
        assert_eq!(cache.kinds[0], BlockKind::MathBlock);
        assert_eq!(cache.kinds[1], BlockKind::MathBlock);
        assert_eq!(cache.kinds[2], BlockKind::MathBlock);
        assert_eq!(cache.kinds[3], BlockKind::Paragraph);

        // Blank line bounds unclosed $$:
        let unclosed = buf("$$\n\\nabla \\times \\vec{F}\n\nnormal prose\n");
        let cache_unclosed = BlockCache::build(&unclosed, true, 4);
        assert_eq!(cache_unclosed.kinds[0], BlockKind::MathBlock);
        assert_eq!(cache_unclosed.kinds[1], BlockKind::MathBlock);
        assert_eq!(cache_unclosed.kinds[2], BlockKind::Blank);
        assert_eq!(cache_unclosed.kinds[3], BlockKind::Paragraph);
    }

    #[test]
    fn text_after_a_closed_one_line_block_makes_it_a_paragraph() {
        let k = |l: &str| classify(l, &Carry::default(), false, true, 4);
        assert_eq!(k("$$x$$"), (BlockKind::MathBlock, Carry::default()));
        assert_eq!(k("  $$x$$  "), (BlockKind::MathBlock, Carry::default()));
        assert_eq!(k("$$E=mc^2$$ is famous"), (BlockKind::Paragraph, Carry::default()));
        assert_eq!(k("$$a$$ and $$b$$"), (BlockKind::Paragraph, Carry::default()));
        assert_eq!(k("$$ x"), (BlockKind::MathBlock, Carry::from(Open::InMath)));
        // An escaped `$` before the last one: not a closing `$$`.
        assert_eq!(k(r"$$a\$$"), (BlockKind::MathBlock, Carry::from(Open::InMath)));
        assert_eq!(
            classify(r"x = \$$", &Carry::from(Open::InMath), false, true, 4),
            (BlockKind::MathBlock, Carry::from(Open::InMath))
        );
        assert_eq!(classify(r"x = \\$$", &Carry::from(Open::InMath), false, true, 4), (BlockKind::MathBlock, Carry::default()));
    }

    fn kinds(text: &str) -> Vec<BlockKind> {
        BlockCache::build(&buf(text), true, 4).kinds
    }

    const NINE: &str = "1. a\n2. b\n3. c\n4. d\n5. e\n6. f\n7. g\n8. h\n9. i\n";

    /// Under `10. ` the text starts at column 4, and so do the blocks in it.
    #[test]
    fn blocks_in_an_item_count_from_its_text_column() {
        let k = kinds(&format!("{NINE}10. j\n    ```\n    1. step\n    ```\n    $$\n    x\n    $$\n    # head\n    ---\n"));
        assert_eq!(k[10], BlockKind::FenceOpen(String::new()));
        assert!(matches!(k[11], BlockKind::FenceBody { .. }), "{:?}", k[11]);
        assert_eq!(k[12], BlockKind::FenceClose);
        assert_eq!(&k[13..16], &[BlockKind::MathBlock, BlockKind::MathBlock, BlockKind::MathBlock]);
        assert_eq!(k[16], BlockKind::Heading(1));
        assert_eq!(k[17], BlockKind::Rule);
        // 4 past the text column is indented code: prose here.
        assert_eq!(kinds(&format!("{NINE}10. j\n        ```\n"))[10], BlockKind::Paragraph);
        // Between the marker and the text column it still counts, as before.
        assert_eq!(kinds(&format!("{NINE}10. j\n   ```\n"))[10], BlockKind::FenceOpen(String::new()));
        // Two levels nested by 2: the text is at column 6.
        let k = kinds("- a\n  - b\n    - c\n      ```\n      x\n      ```\n");
        assert_eq!(k[3], BlockKind::FenceOpen(String::new()));
        assert!(matches!(k[4], BlockKind::FenceBody { .. }));
        // The item's own spacing sets its text column: `-   a` is at 4.
        assert_eq!(kinds("-   a\n    # h\n")[1], BlockKind::Heading(1));
        // `-      a` (5+ spaces) and `-` alone: one column past the marker.
        assert_eq!(kinds("-      a\n      # h\n")[1], BlockKind::Paragraph);
        assert_eq!(kinds("-\n      # h\n")[1], BlockKind::Paragraph);
    }

    /// Inside means what `Lists::bounds` says: deeper than the marker, a lazy
    /// line, or past blank lines.
    #[test]
    fn an_item_lasts_as_long_as_it_does_in_the_editor() {
        let fence = |t: &str| kinds(t.trim_end()).last().cloned().unwrap();
        let open = BlockKind::FenceOpen(String::new());
        assert_eq!(fence(&format!("{NINE}10. j\n\n\n    ```\n")), open, "past blank lines");
        assert_eq!(fence(&format!("{NINE}10. j\nlazy\n    ```\n")), open, "after a lazy line");
        assert_eq!(fence(&format!("{NINE}10. j\n    para\n\n    ```\n")), open, "after a paragraph in it");
        assert_eq!(fence(&format!("{NINE}10. j\n    ```\n    x\n    ```\n    ```\n")), open, "after a fence in it");
        assert_eq!(fence("- a\n  - b\n  ```\n  x\n  ```\n      ```\n"), BlockKind::Paragraph, "b ended at the fence");
        let prose = BlockKind::Paragraph;
        assert_eq!(fence(&format!("{NINE}10. j\n\nafter\n    ```\n")), prose, "a blank line ends laziness");
        assert_eq!(fence(&format!("{NINE}10. j\n# h\n    ```\n")), prose, "a heading ends the list");
        assert_eq!(fence(&format!("{NINE}10. j\n```\nx\n```\n    ```\n")), prose, "so does a fence at 0");
        assert_eq!(fence("    ```\n"), prose, "outside any list");
        // A lazy line in a fence is code, not the list's.
        assert_eq!(fence(&format!("{NINE}10. j\n    ```\nx\n    ```\n    ```\n")), open);
        // A table row ends an item only when it is not deeper than the marker.
        assert_eq!(fence("- a\n  | x |\n  |---|\n  # h\n").clone(), BlockKind::Heading(1));
    }

    /// Typing inside a list must leave the cache as a rebuild would: the
    /// carry now holds the open items, so random edits check the rescan.
    #[test]
    fn incremental_invalidation_matches_a_rebuild_in_lists() {
        let pool = [
            "", "- a", "  - b", "    - c", "10. j", "1. x", "   ```", "    ```", "      ```", "    $$", "$$",
            "lazy", "    para", "# h", "    # h", "  ---", "| a |", "|---|", "\tx", "\t- t", "-   w", "> q",
        ];
        let mut seed = 0x2545_f491_u64;
        let mut next = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        for _ in 0..300 {
            let lines: Vec<&str> = (0..12).map(|_| pool[next(pool.len())]).collect();
            let mut b = buf(&(lines.join("\n") + "\n"));
            let mut cache = BlockCache::build(&b, true, 4);
            for _ in 0..6 {
                let at = next(12);
                let start = b.rope.line_to_char(at);
                let end = b.rope.line_to_char(at + 1) - 1;
                b.delete_chars(start, end);
                b.insert_str(Cursor::new(at, 0), pool[next(pool.len())]);
                cache.invalidate_from(&b, at, at);
                let fresh = BlockCache::build(&b, true, 4);
                assert_eq!(cache.kinds, fresh.kinds, "{}", b.rope);
                assert_eq!(cache.carry, fresh.carry, "{}", b.rope);
            }
        }
    }

    /// An edit that adds or removes lines stops rescanning once the state
    /// settles, as one that keeps the count does — and still agrees with a
    /// full build, whatever it added or removed, after one edit or several.
    #[test]
    fn a_line_count_change_rescans_only_near_the_edit() {
        let mut b = buf(&"para\n\n".repeat(500));
        let mut cache = BlockCache::build(&b, true, 4);
        b.clear_dirty();
        b.insert_str(Cursor::new(400, 2), "\n");
        let (first, last) = b.take_dirty().unwrap();
        let stop = cache.invalidate_from(&b, first, last);
        assert!(stop < 410, "rescanned to line {stop} of {}", b.line_count());
        assert_eq!(cache.kinds, BlockCache::build(&b, true, 4).kinds);

        let pool = ["```", "```rust", "$$", "| a | b |", "|---|---|", "- item", "  more", "# h", "", "text", "> q", "a\nb", "\n\n"];
        let mut seed = 11u64;
        let mut next = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        for _ in 0..300 {
            let lines: Vec<&str> = (0..16).map(|_| pool[next(pool.len())]).collect();
            let mut b = buf(&(lines.join("\n") + "\n"));
            let mut cache = BlockCache::build(&b, true, 4);
            b.clear_dirty();
            for _ in 0..6 {
                // One to three edits between rescans, each inserting or
                // deleting whole or partial lines.
                for _ in 0..1 + next(3) {
                    let len = b.rope.len_chars();
                    if next(2) == 0 && len > 0 {
                        let from = next(len);
                        let to = (from + 1 + next(12)).min(len);
                        b.delete_chars(from, to);
                    } else {
                        let line = next(b.line_count());
                        let piece = format!("{}\n", pool[next(pool.len())]);
                        b.insert_str(Cursor::new(line, 0), &piece);
                    }
                }
                let Some((first, last)) = b.take_dirty() else { continue };
                cache.invalidate_from(&b, first, last);
                let fresh = BlockCache::build(&b, true, 4);
                assert_eq!(cache.kinds, fresh.kinds, "{}", b.rope);
                assert_eq!(cache.carry, fresh.carry, "{}", b.rope);
            }
        }
    }

    /// An edit on the first lines resumes from the head of the file rather than
    /// rebuilding it, and stops as soon as the state settles.
    #[test]
    fn an_edit_on_the_first_line_rescans_only_near_it() {
        let mut b = buf(&"para\n\n".repeat(500));
        let mut cache = BlockCache::build(&b, true, 4);
        b.clear_dirty();
        for (line, text) in [(0, "# "), (0, "\n"), (1, "x")] {
            b.insert_str(Cursor::new(line, 0), text);
            let (first, last) = b.take_dirty().unwrap();
            let stop = cache.invalidate_from(&b, first, last);
            assert!(stop < 10, "{text:?} on line {line} rescanned to line {stop}");
            assert_eq!(cache.kinds, BlockCache::build(&b, true, 4).kinds);
            assert_eq!(cache.carry, BlockCache::build(&b, true, 4).carry);
        }
        // What the head of the file opens still reaches as far as it goes.
        b.insert_exact(Cursor::new(0, 0), "```\n");
        let (first, last) = b.take_dirty().unwrap();
        cache.invalidate_from(&b, first, last);
        assert_eq!(cache.kinds, BlockCache::build(&b, true, 4).kinds);
    }

    /// Deleting several lines leaves a bracket of one line — the join — and
    /// that is enough: the lines below it are the old ones, shifted.
    #[test]
    fn a_multi_line_delete_with_a_one_line_bracket_matches_a_full_build() {
        let text = "intro\n```\ncode\n```\n- a\n  b\n| x | y |\n|---|---|\n| 1 | 2 |\n\nend\n".repeat(20);
        for (from, lines) in [(3, 5), (1, 2), (0, 7), (40, 30), (100, 3)] {
            let mut b = buf(&text);
            let mut cache = BlockCache::build(&b, true, 4);
            b.clear_dirty();
            let start = b.rope.line_to_char(from);
            let end = b.rope.line_to_char(from + lines);
            b.delete_chars(start, end);
            cache.invalidate_from(&b, from, from);
            let fresh = BlockCache::build(&b, true, 4);
            assert_eq!(cache.kinds, fresh.kinds, "deleting {lines} at {from}");
            assert_eq!(cache.carry, fresh.carry, "deleting {lines} at {from}");
        }
    }

    #[test]
    fn math_off_classifies_dollar_lines_as_without_math() {
        let b = buf("$$\n# Heading\n- item\n$$x$$\n```\n$$\n```\n");
        let cache = BlockCache::build(&b, false, 4);
        assert_eq!(cache.kinds[0], BlockKind::Paragraph);
        assert_eq!(cache.kinds[1], BlockKind::Heading(1));
        assert!(matches!(cache.kinds[2], BlockKind::ListItem { .. }));
        assert_eq!(cache.kinds[3], BlockKind::Paragraph);
        assert_eq!(cache.kinds[4], BlockKind::FenceOpen(String::new()));
        assert!(matches!(cache.kinds[5], BlockKind::FenceBody { .. }));
        assert_eq!(cache.kinds[6], BlockKind::FenceClose);
        assert!(!cache.carry.contains(&Carry::from(Open::InMath)));
    }

    fn tex_buf(text: &str) -> Buffer {
        let mut b = buf(text);
        b.syntax = Syntax::Tex;
        b
    }

    /// A TeX buffer carries the highlighter's state, and only that: no
    /// Markdown structure, and nothing for a line that leaves nothing open.
    #[test]
    fn tex_lines_carry_the_highlighter_state() {
        use crate::render::tex::TexCont;
        let b = tex_buf("# h\n\\begin{verbatim}\n- x\n\n\\end{verbatim}\n$$\na\n$$\ntext\n");
        let c = BlockCache::build(&b, true, 4);
        let open: Vec<Open> = c.carry.iter().map(|c| c.open.clone()).collect();
        let v = Open::Tex(TexCont::Verbatim(0));
        let m = Open::Tex(TexCont::DisplayDollars);
        assert_eq!(open, [Open::None, Open::None, v.clone(), v.clone(), v, Open::None, m.clone(), m, Open::None, Open::None]);
        for (i, k) in c.kinds.iter().enumerate() {
            let want = if (5..8).contains(&i) { "MathBlock" } else { "Paragraph or Blank" };
            assert!(
                matches!((k, want), (BlockKind::MathBlock, "MathBlock") | (BlockKind::Paragraph | BlockKind::Blank, "Paragraph or Blank")),
                "line {i}: {k:?}"
            );
        }
        assert!(c.carry.iter().all(|c| !c.in_list()));
        assert!(!c.math_open_at_end);
    }

    /// The kinds of a TeX buffer's lines, `M` for a display math line, `.`
    /// for anything else, and the display blocks found in them.
    fn tex_kinds(text: &str) -> (String, Vec<std::ops::Range<usize>>) {
        let c = BlockCache::build(&tex_buf(text), true, 4);
        let kinds = c.kinds.iter().map(|k| if *k == BlockKind::MathBlock { 'M' } else { '.' }).collect();
        (kinds, crate::render::hidden::math_blocks(&c).to_vec())
    }

    /// Each opener at the start of a line opens a display block that its own
    /// closer ends, over several lines or on one.
    #[test]
    fn tex_display_blocks_open_and_close_with_their_own_delimiters() {
        for (open, close) in [
            ("$$", "$$"),
            ("\\[", "\\]"),
            ("\\begin{equation}", "\\end{equation}"),
            ("\\begin {equation}", "\\end\t{equation}"),
            ("\\begin{equation*}", "\\end{equation*}"),
            ("\\begin{align}", "\\end{align}"),
            ("\\begin{align*}", "\\end{align*}"),
            ("\\begin{gather}", "\\end{gather}"),
            ("\\begin{gather*}", "\\end{gather*}"),
            ("\\begin{displaymath}", "\\end{displaymath}"),
        ] {
            let (k, b) = tex_kinds(&format!("a\n  {open}\n  x \\\\ y\n  {close}\nb\n"));
            assert_eq!((k.as_str(), b), (".MMM..", vec![std::ops::Range { start: 1, end: 4 }]), "{open}");
            let (k, b) = tex_kinds(&format!("a\n{open} x {close}\n{open} x {close} % c\nb\n"));
            assert_eq!((k.as_str(), b.as_slice()), (".MM..", &[1..2, 2..3][..]), "{open} one line");
            // Text after the closer: a paragraph that holds math.
            let (k, b) = tex_kinds(&format!("{open} x {close} and so\n"));
            assert_eq!((k.as_str(), b.len()), ("..", 0), "{open} then text");
        }
    }

    /// A closer of another kind does not close a block: `$$` inside `\[`
    /// is not its end, nor `\end{align}` an equation's. Unclosed, the block
    /// runs on as the highlighter's region does, and no block is found.
    #[test]
    fn a_tex_block_closes_only_with_its_own_closer() {
        let (k, b) = tex_kinds("\\[\nx\n$$\ny\n\\]\nz\n");
        assert_eq!((k.as_str(), b), ("MMMMM..", vec![std::ops::Range { start: 0, end: 5 }]));
        let (k, b) = tex_kinds("\\begin{equation}\nx\n\\end{align}\n\\end{equation}\n");
        assert_eq!((k.as_str(), b), ("MMMM.", vec![std::ops::Range { start: 0, end: 4 }]));
        let (k, b) = tex_kinds("$$\nx\n\\]\n\nmore\n");
        assert_eq!((k.as_str(), b.len()), ("MMMMMM", 0), "unclosed: to the end, and no block");
    }

    /// What opens no block: an opener after text, an environment the layout
    /// has no form for, and anything in verbatim. Lines of a region opened
    /// mid-line are math, but in no block.
    #[test]
    fn tex_lines_that_open_no_block() {
        let (k, b) = tex_kinds("see \\[\nx\n\\]\nz\n");
        assert_eq!((k.as_str(), b.len()), (".MM..", 0));
        let (k, b) = tex_kinds("\\begin{multline}\na\n\\end{multline}\n");
        assert_eq!((k.as_str(), b.len()), ("....", 0));
        let (k, b) = tex_kinds("\\begin{verbatim}\n\\[\nx\n\\]\n\\end{verbatim}\n");
        assert_eq!((k.as_str(), b.len()), ("......", 0));
        let (k, b) = tex_kinds("% \\[\nx\n");
        assert_eq!((k.as_str(), b.len()), ("...", 0));
    }

    /// Body edits in a TeX file rescan a line or two; opening a verbatim
    /// environment mid-file rescans to the end (everything below is its
    /// body), and so does closing it again; a whole block pasted at once
    /// stops right after its closer.
    #[test]
    fn a_tex_edit_rescans_only_as_far_as_the_state_moves() {
        let mut b = tex_buf(&"Some \\emph{text} $x$ % c\n\n".repeat(500));
        let mut cache = BlockCache::build(&b, true, 4);
        b.clear_dirty();
        b.insert_str(Cursor::new(400, 0), "more \\cmd ");
        let (first, last) = b.take_dirty().unwrap();
        assert!(cache.invalidate_from(&b, first, last) < 403);

        b.insert_str(Cursor::new(300, 0), "\\begin{verbatim}");
        let (first, last) = b.take_dirty().unwrap();
        assert_eq!(cache.invalidate_from(&b, first, last), b.line_count() - 1, "to the end");
        assert_eq!(cache.carry, BlockCache::build(&b, true, 4).carry);

        b.insert_str(Cursor::new(310, 0), "\\end{verbatim}");
        let (first, last) = b.take_dirty().unwrap();
        assert_eq!(cache.invalidate_from(&b, first, last), b.line_count() - 1, "to the end again");
        assert_eq!(cache.carry, BlockCache::build(&b, true, 4).carry);
        assert_eq!(cache.carry[311].open, Open::None);
        assert!(matches!(cache.carry[305].open, Open::Tex(_)));

        b.insert_str(Cursor::new(200, 0), "\\[\nx\n\\]\n");
        let (first, last) = b.take_dirty().unwrap();
        assert!(cache.invalidate_from(&b, first, last) < 206);
        assert_eq!(cache.carry, BlockCache::build(&b, true, 4).carry);
    }

    /// Random TeX edits, one or several between rescans, adding and removing
    /// lines: the kept state always matches a full build.
    #[test]
    fn tex_edits_match_a_full_build() {
        let pool = [
            "\\begin{verbatim}", "\\end{verbatim}", "$$", "\\[", "\\]", "\\begin{align*}", "\\end{align*}", "% $$",
            "text", "", "\\verb|$$|", "$x$", "\\section{a", "\\begin{lstlisting}[x]", "\\end{lstlisting}", "a\nb", "\n\n",
        ];
        let mut seed = 23u64;
        let mut next = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        for _ in 0..300 {
            let lines: Vec<&str> = (0..16).map(|_| pool[next(pool.len())]).collect();
            let mut b = tex_buf(&(lines.join("\n") + "\n"));
            let mut cache = BlockCache::build(&b, true, 4);
            b.clear_dirty();
            for _ in 0..6 {
                for _ in 0..1 + next(3) {
                    let len = b.rope.len_chars();
                    if next(2) == 0 && len > 0 {
                        let from = next(len);
                        let to = (from + 1 + next(12)).min(len);
                        b.delete_chars(from, to);
                    } else {
                        let line = next(b.line_count());
                        let piece = format!("{}\n", pool[next(pool.len())]);
                        b.insert_str(Cursor::new(line, 0), &piece);
                    }
                }
                let Some((first, last)) = b.take_dirty() else { continue };
                cache.invalidate_from(&b, first, last);
                let fresh = BlockCache::build(&b, true, 4);
                assert_eq!(cache.kinds, fresh.kinds, "{}", b.rope);
                assert_eq!(cache.carry, fresh.carry, "{}", b.rope);
            }
        }
    }
}
