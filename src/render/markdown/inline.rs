//! Pass B — inline scan, left to right: links and what binds tighter, then
//! emphasis around them (see `scan`).
//!
//! Delimiter matching is deliberately naive-but-safe: an opener is honored only
//! if a matching closer exists later on the SAME line. Unbalanced markers render
//! as plain text — which is exactly right while the user is mid-word typing
//! `**` before the closing pair exists.
//!
//! Markers are DIMMED, never concealed: this pass styles the active line
//! too, which must show its source 1:1. Hiding them on other lines is the
//! conceal map's job.

use std::ops::Range;

use crate::config::schema::MarkdownConfig;
use crate::render::theme::{Attrs, Color, Style, Theme};
use crate::render::StyledSpan;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Inline {
    Bold,
    Italic,
    BoldItalic,
    Strikethrough,
    Highlight,
    Code,
    Link,
    WikiLink,
    Image,
    Tag,
    Autolink,
    /// `\*` — the backslash is dimmed, the next char is literal.
    Escape,
    /// Inline LaTeX delimited by `$…$`
    Latex,
}

pub struct InlineSpan {
    pub kind: Inline,
    /// The whole construct including markers.
    pub outer: Range<usize>,
    /// The rendered body, excluding markers.
    pub inner: Range<usize>,
}

/// Scan one line. Char-indexed ranges.
///
/// Guarantees, enforced by tests and fuzzing:
///   - never panics on arbitrary input
///   - spans never overlap and never exceed the line's char length
///
/// Two passes, in CommonMark's order of precedence. `tight` finds what binds
/// tighter than a link (escapes, code spans, math, autolinks, wiki links) and
/// the links and images themselves; `loose` then finds emphasis, `~~`, `==`
/// and tags in the text between them. Emphasis may hold a whole link or code
/// span (`**see [docs](u)**`) but never starts or ends inside one, so
/// `[*](u) *b*` is a link and then `b` in italics.
pub fn scan(line: &str, cfg: &MarkdownConfig) -> Vec<InlineSpan> {
    let chars: Vec<char> = line.chars().collect();
    scan_chars(&chars, cfg)
}

/// `scan` over a line already split into chars.
fn scan_chars(chars: &[char], cfg: &MarkdownConfig) -> Vec<InlineSpan> {
    let atoms = tight(chars, cfg);
    loose(chars, atoms, cfg)
}

/// What the editor styles on a line: `scan`'s spans and, right after each
/// span, what its body holds that the editor styles there too. A link's text
/// is read as the top level is, except for links (``[**see** `x` \* #t](u)``):
/// links do not nest, and a picture or address in the text is the outer
/// link's. An emphasis, `~~` or `==` is read for the links in it
/// (`**see [docs](u)**`), and those links' text again
/// (`**see [_docs_](u)**`).
///
/// The spans are in order of their start. Those after a span that start in
/// its body lie wholly in it, and are the only ones that overlap another;
/// the rest keep `scan`'s guarantees. Emphasis is not read for emphasis or
/// code, as at the top level (`**a _b_**` shows the underscores), and an
/// image's alt text is plain. Export reads `scan` and nests on its own.
pub fn scan_styled(line: &str, cfg: &MarkdownConfig) -> Vec<InlineSpan> {
    let chars: Vec<char> = line.chars().collect();
    let spans = scan_chars(&chars, cfg);
    if !spans.iter().any(|s| s.kind == Inline::Link || is_prose_wrap(s.kind)) {
        return spans;
    }
    let mut out = Vec::with_capacity(spans.len());
    styled_into(&chars, spans, false, cfg, &mut out);
    out
}

/// `scan_styled`'s walk: each span in `spans`, then what its body holds.
/// `in_link` is set inside a link's text, where no link is read.
///
/// A link's text holds no link and an emphasis no emphasis, so this goes
/// three levels at most: emphasis, a link in it, emphasis in that.
fn styled_into(chars: &[char], spans: Vec<InlineSpan>, in_link: bool, cfg: &MarkdownConfig, out: &mut Vec<InlineSpan>) {
    for sp in spans {
        let keep: Option<Keep> = match sp.kind {
            Inline::Link => Some(|k| !is_link_like(k)),
            kind if is_prose_wrap(kind) && !in_link => Some(is_link_like),
            _ => None,
        };
        let body = sp.inner.clone();
        let link = sp.kind == Inline::Link;
        out.push(sp);
        if let Some(keep) = keep {
            let off = body.start;
            let atoms = tight(&chars[body.clone()], cfg);
            // Emphasis keeps only links, which only the first pass finds: a
            // body where it found none holds nothing more to read.
            if link || atoms.iter().any(|s| keep(s.kind)) {
                let held: Vec<InlineSpan> = loose(&chars[body], atoms, cfg)
                    .into_iter()
                    .filter(|s| keep(s.kind))
                    .map(|s| s.shifted(off))
                    .collect();
                styled_into(chars, held, in_link || link, cfg, out);
            }
        }
    }
}

/// Which kinds a span's body is read for in `scan_styled`.
type Keep = fn(Inline) -> bool;

/// Emphasis, `~~` and `==`: what wraps prose and is read for links.
fn is_prose_wrap(kind: Inline) -> bool {
    matches!(
        kind,
        Inline::Bold | Inline::Italic | Inline::BoldItalic | Inline::Strikethrough | Inline::Highlight
    )
}

/// Links, wiki links, addresses and pictures: what is styled as a link in
/// emphasis.
fn is_link_like(kind: Inline) -> bool {
    matches!(kind, Inline::Link | Inline::WikiLink | Inline::Autolink | Inline::Image)
}

impl InlineSpan {
    /// The span `off` chars further right: one found in a slice of the line.
    fn shifted(self, off: usize) -> Self {
        InlineSpan {
            kind: self.kind,
            outer: self.outer.start + off..self.outer.end + off,
            inner: self.inner.start + off..self.inner.end + off,
        }
    }
}

/// The first pass: escapes, code spans, math, autolinks, wiki links, and
/// links and images, left to right.
///
/// Each `[` (or `![`) this pass reaches waits on a stack, and a `]` it
/// reaches takes the nearest one; the two make a link when a `(…)` follows.
/// What another construct here took — a `]` in a code span, an escaped
/// `\]`, a `[[wiki]]` — is not a bracket, so a link's text may hold any of
/// those and balanced `[…]`, including an image (the README badge
/// `[![alt](img)](url)`).
fn tight(chars: &[char], cfg: &MarkdownConfig) -> Vec<InlineSpan> {
    let len = chars.len();
    let mut spans = Vec::new();
    let mut wiki_close = None;
    let mut parens: Option<Parens> = None;
    // A backtick run this long or longer has no closer from here on, so
    // `code_at` need not look again: what keeps a line of `` [` `` linear.
    let mut no_code = usize::MAX;
    let mut open: Vec<Opener> = Vec::new();
    // The `[` of the last link formed. A `[` before it that still waits was
    // open around that link, and links do not nest: it is text now
    // (`[a [b](c) d](e)` links only `b`). An image may still hold one.
    let mut last_link: Option<usize> = None;
    let mut i = 0;
    while i < len {
        let found = match chars[i] {
            '\\' => escape_at(chars, i),
            '`' => {
                let run = run_len(chars, i, '`');
                let code = if run < no_code { code_at(chars, i) } else { None };
                if code.is_none() {
                    no_code = no_code.min(run);
                }
                code
            }
            '[' if cfg.wiki_links && chars.get(i + 1) == Some(&'[') => wiki_at(chars, i, &mut wiki_close),
            'h' => autolink_at(chars, i),
            '<' => angle_autolink_at(chars, i),
            '$' if cfg.math => {
                if chars.get(i + 1) == Some(&'$') {
                    latex_delimited_at(chars, i)
                } else {
                    latex_at(chars, i)
                }
            }
            _ => None,
        };
        if let Some(span) = found {
            // A match always starts at `i` and ends past it, so `i` advances
            // and the emitted spans stay ordered and non-overlapping.
            i = span.outer.end.max(i + 1);
            spans.push(span);
            continue;
        }
        match chars[i] {
            '[' => open.push(Opener { at: i, image: false, spans: spans.len() }),
            // `![[note]]` is an embed: the `!` stays a character and the
            // wiki link after it is read next.
            '!' if chars.get(i + 1) == Some(&'[')
                && !(cfg.wiki_links
                    && chars.get(i + 2) == Some(&'[')
                    && wiki_at(chars, i + 1, &mut wiki_close).is_some()) =>
            {
                open.push(Opener { at: i + 1, image: true, spans: spans.len() });
                i += 1;
            }
            ']' => {
                if let Some(o) = open.pop() {
                    let active = o.image || last_link.is_none_or(|l| l < o.at);
                    let close = (active && chars.get(i + 1) == Some(&'('))
                        .then(|| parens.get_or_insert_with(|| Parens::new(chars)).link_close(chars, i + 2))
                        .flatten();
                    if let Some(close) = close {
                        // The text's own spans give way to the link; export
                        // reads the text again for what is inside it.
                        spans.truncate(o.spans);
                        spans.push(InlineSpan {
                            kind: if o.image { Inline::Image } else { Inline::Link },
                            outer: if o.image { o.at - 1 } else { o.at }..close + 1,
                            inner: o.at + 1..i,
                        });
                        if !o.image {
                            last_link = Some(o.at);
                        }
                        // On past the address: a bracket in it is not one.
                        i = close + 1;
                        continue;
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }
    spans
}

/// A `[` or `![` the first pass has passed, waiting for its `]`.
struct Opener {
    /// Where the `[` is.
    at: usize,
    image: bool,
    /// How many spans the pass had found when it passed the `[`; those after
    /// are inside the text.
    spans: usize,
}

/// The second pass: emphasis, `~~`, `==` and tags in the text around what
/// `tight` found (`atoms`), which come through as they are unless emphasis
/// holds them whole.
fn loose(chars: &[char], atoms: Vec<InlineSpan>, cfg: &MarkdownConfig) -> Vec<InlineSpan> {
    let len = chars.len();
    let mut gaps = Gaps { chars, atoms: &atoms, closers: [(usize::MAX, None); 12] };
    let mut found_all = Vec::new();
    // The first atom not behind `i`.
    let mut next = 0;
    let mut i = 0;
    while i < len {
        // Atoms that emphasis took whole are behind `i`.
        while atoms.get(next).is_some_and(|a| a.outer.start < i) {
            next += 1;
        }
        if let Some(atom) = atoms.get(next).filter(|a| a.outer.start == i) {
            i = atom.outer.end;
            next += 1;
            continue;
        }
        let next_atom = atoms.get(next).map_or(len, |a| a.outer.start);
        let found = match chars[i] {
            '*' | '_' => gaps.emphasis_at(i, chars[i]),
            '~' => gaps.pair_at(i, '~', Inline::Strikethrough),
            '=' if cfg.highlight => gaps.pair_at(i, '=', Inline::Highlight),
            // A tag is letters, so it stops at the next atom's first one.
            '#' if cfg.tags => tag_at(&chars[..next_atom], i),
            _ => None,
        };
        match found {
            Some(span) => {
                i = span.outer.end.max(i + 1);
                found_all.push(span);
            }
            None => i += 1,
        }
    }
    // In order, without the atoms a span found here holds whole.
    let mut out = Vec::with_capacity(atoms.len() + found_all.len());
    let mut atoms = atoms.into_iter().peekable();
    for span in found_all {
        while let Some(atom) = atoms.next_if(|a| a.outer.start < span.outer.start) {
            out.push(atom);
        }
        while atoms.next_if(|a| a.outer.start < span.outer.end).is_some() {}
        out.push(span);
    }
    out.extend(atoms);
    out
}

/// Where the second pass looks for closing markers: in the text between the
/// first pass's atoms, never inside one (`*a `*` b*` closes on the last star).
struct Gaps<'a> {
    chars: &'a [char],
    atoms: &'a [InlineSpan],
    /// For each marker (`*`, `_`, `~`, `=`) and length (1–3): where a search
    /// for a closer last began, and what it found. A later search from
    /// further right that is not inside a run of the marker walks the same
    /// way from there on, so the answer holds until the scan passes it. Without
    /// it a line of `**a ` walked to its end at every opener.
    closers: [(usize, Option<usize>); 12],
}

impl Gaps<'_> {
    /// `*` / `**` / `***`, and the same with `_`. The run length picks italic /
    /// bold / both. The opener must be followed, and the closer preceded, by a
    /// non-space, so `2 * 3 * 4` stays plain; `_` also stays plain inside a word.
    fn emphasis_at(&mut self, i: usize, ch: char) -> Option<InlineSpan> {
        let chars = self.chars;
        let run = run_len(chars, i, ch);
        if !can_open(chars, i, run, ch) {
            return None;
        }
        let n = run.min(3);
        let kind = match n {
            3 => Inline::BoldItalic,
            2 => Inline::Bold,
            _ => Inline::Italic,
        };
        let open_end = i + n;
        let close = self.find_closer(open_end, ch, n)?;
        if close <= open_end || all_blank(chars, open_end..close) {
            return None;
        }
        Some(InlineSpan {
            kind,
            outer: i..close + n,
            inner: open_end..close,
        })
    }

    /// A two-character symmetric fence: `~~x~~`, `==x==`. Spaced like emphasis:
    /// `a == b == c` stays plain.
    fn pair_at(&mut self, i: usize, ch: char, kind: Inline) -> Option<InlineSpan> {
        let chars = self.chars;
        let run = run_len(chars, i, ch);
        if run < 2 || !can_open(chars, i, run, ch) {
            return None;
        }
        let open_end = i + 2;
        let close = self.find_closer(open_end, ch, 2)?;
        if close <= open_end || all_blank(chars, open_end..close) {
            return None;
        }
        Some(InlineSpan {
            kind,
            outer: i..close + 2,
            inner: open_end..close,
        })
    }

    /// The first closing run of at least `n` of `ch` at or after `from`,
    /// outside every atom.
    ///
    /// A closer may not follow whitespace or be escaped, and a `_` closer may not
    /// be followed by a letter or digit (so `snake_case` stays plain). A run that
    /// fails is skipped whole: `*a **` must not close on the second star alone.
    ///
    /// An escape is an atom, so the search never stops on its star; the
    /// backslash that escapes a closer here ends a bare address
    /// (`*a https://x.y\*`), whose atom took it without the star.
    fn find_closer(&mut self, from: usize, ch: char, n: usize) -> Option<usize> {
        let chars = self.chars;
        let slot = match ch {
            '*' => 0,
            '_' => 3,
            '~' => 6,
            _ => 9,
        } + n.clamp(1, 3)
            - 1;
        // A search from `from` walks as an earlier one did once that one
        // reached `from`, unless the earlier one stepped over it inside a run
        // of `ch` — the opener's own run, when it is longer than `n`.
        let aligned = from == 0 || chars[from - 1] != ch || chars.get(from) != Some(&ch);
        if aligned {
            let (began, found) = self.closers[slot];
            if began <= from && found.is_none_or(|c| c >= from) {
                return found;
            }
        }
        let mut atom = self.atoms.partition_point(|a| a.outer.start < from);
        let mut j = from;
        let found = loop {
            if j >= chars.len() {
                break None;
            }
            if self.atoms.get(atom).is_some_and(|a| a.outer.start == j) {
                j = self.atoms[atom].outer.end;
                atom += 1;
                continue;
            }
            if chars[j] != ch {
                j += 1;
                continue;
            }
            let run = run_len(chars, j, ch);
            let after = chars.get(j + run);
            let ok = run >= n
                && j > 0
                && !chars[j - 1].is_whitespace()
                && !is_escaped(chars, j)
                && !(ch == '_' && after.is_some_and(|c| c.is_alphanumeric()));
            if ok {
                break Some(j);
            }
            j += run;
        };
        if aligned {
            self.closers[slot] = (from, found);
        }
        found
    }
}

/// A line's parentheses, matched once, so that closing the `(…)` after each
/// `](` does not walk the rest of the line: a line of `[a](()` repeated took
/// half a second.
///
/// Sorted positions keep the index small on prose lines. Each close is
/// stored once, and only openers carry an answer for a balanced walk.
struct Parens {
    /// Opener position and the first close that takes its suffix below zero.
    opens: Positions<(usize, usize)>,
    closes: Positions<usize>,
    /// Used only by the last-resort search for a literal close.
    escaped_closes: Positions<usize>,
    spaces: Positions<usize>,
}

/// Lookups follow the scanner: each position can be passed only once.
struct Positions<T> {
    items: Vec<T>,
    next: usize,
}

impl<T: Copy> Positions<T> {
    fn new(items: Vec<T>) -> Self {
        Self { items, next: 0 }
    }

    fn at_or_after(&mut self, from: usize, position: impl Fn(T) -> usize) -> Option<T> {
        while let Some(&item) = self.items.get(self.next) {
            if position(item) >= from {
                return Some(item);
            }
            self.next += 1;
        }
        None
    }
}

impl Parens {
    fn new(chars: &[char]) -> Self {
        let mut opens = Vec::new();
        let mut closes = Vec::new();
        let mut escaped_closes = Vec::new();
        let mut spaces = Vec::new();
        // A backslash skips the next character in the balanced and URL walks.
        let mut escaped = false;
        for (k, &c) in chars.iter().enumerate() {
            if escaped {
                if c == ')' {
                    escaped_closes.push(k);
                }
                escaped = false;
                continue;
            }
            match c {
                '\\' => escaped = true,
                '(' => opens.push((k, usize::MAX)),
                ')' => closes.push(k),
                c if c.is_whitespace() => spaces.push(k),
                _ => {}
            }
        }

        // Walking backwards, the stack holds the unmatched closes in the
        // suffix. This opener consumes the nearest one. The new top is where
        // a forward walk starting at this opener first goes below zero.
        // Stack entries are runs of indices into `closes`: a long tail of
        // literal closes needs only one range of scratch space.
        let mut remaining = closes.len();
        let mut stack: Vec<std::ops::Range<usize>> = Vec::new();
        for (open, answer) in opens.iter_mut().rev() {
            let end = remaining;
            while remaining > 0 && closes[remaining - 1] > *open {
                remaining -= 1;
            }
            if remaining < end {
                stack.push(remaining..end);
            }
            if let Some(run) = stack.last_mut() {
                run.start += 1;
                if run.start == run.end {
                    stack.pop();
                }
            }
            if let Some(run) = stack.last() {
                *answer = closes[run.start];
            }
        }
        Self {
            opens: Positions::new(opens),
            closes: Positions::new(closes),
            escaped_closes: Positions::new(escaped_closes),
            spaces: Positions::new(spaces),
        }
    }

    /// The `)` that closes the `(…)` starting at `from`, as CommonMark finds
    /// it: the address may hold balanced parentheses
    /// (`wiki/Rust_(language)`), may be written `<…>`, and may be followed by
    /// a `"title"`. When the `(…)` does not have that shape — `[a](my
    /// note.md)`, an unbalanced `(` — the first balancing `)`, then simply the
    /// first `)`, closes it, so a link still forms wherever it formed before.
    /// Calls must advance through the line.
    fn link_close(&mut self, chars: &[char], from: usize) -> Option<usize> {
        let len = chars.len();
        let from = from.min(len);
        let close = self.closes.at_or_after(from, |p| p).unwrap_or(len);
        let balanced = match self.opens.at_or_after(from, |(p, _)| p) {
            Some((open, answer)) if open < close => answer.min(len),
            _ => close,
        };
        self.well_formed_close(chars, from, balanced)
            .or_else(|| (balanced < len).then_some(balanced))
            .or_else(|| {
                let plain = close.min(self.escaped_closes.at_or_after(from, |p| p).unwrap_or(len));
                (plain < len).then_some(plain)
            })
    }

    /// `link_close`'s first try: `(url "title")` exactly.
    fn well_formed_close(&mut self, chars: &[char], from: usize, balanced: usize) -> Option<usize> {
        let skip_ws = |mut j: usize| {
            while chars.get(j).is_some_and(|c| c.is_whitespace()) {
                j += 1;
            }
            j
        };
        let start = skip_ws(from);
        let j = if chars.get(start) == Some(&'<') {
            dest_end(chars, start)?
        } else {
            // Skipping leading whitespace cannot cross a parenthesis.
            let space = self.spaces.at_or_after(start, |p| p).unwrap_or(chars.len());
            space.min(balanced)
        };
        let mut j = skip_ws(j);
        if chars.get(j) != Some(&')') {
            j = skip_ws(title_end(chars, j)?);
        }
        (chars.get(j) == Some(&')')).then_some(j)
    }
}

/// The link span the cursor sits in, if it sits in one.
///
/// `!` is not part of an unexpanded `![[…]]`'s span: the scan leaves it a
/// character, since a wiki link follows it, and `wiki_at` matches the
/// `[[…]]` alone. That is fine for styling — the bang is
/// one dim character — but a reader whose cursor is ON the bang still means the
/// embed, so the bang is accepted here as belonging to the span after it.
///
/// The scan's spans are flat: emphasis holds a link whole
/// (`**see [docs](u)**`), and a link holds what is in its text. Both are
/// read again for the span under the cursor.
pub fn span_at(line: &str, col: usize, cfg: &MarkdownConfig) -> Option<InlineSpan> {
    let chars: Vec<char> = line.chars().collect();
    let bang = chars.get(col) == Some(&'!');
    let under = |s: &InlineSpan| s.outer.contains(&col) || (bang && s.outer.start == col + 1);
    let mut found = scan_chars(&chars, cfg).into_iter().find(under)?;
    // Into emphasis, `~~` and `==`, as deep as they go, for whatever is
    // under the cursor there.
    while is_prose_wrap(found.kind) && found.inner.contains(&col) {
        let off = found.inner.start;
        let Some(inner) = scan_chars(&chars[found.inner.clone()], cfg).into_iter().map(|s| s.shifted(off)).find(under)
        else {
            break;
        };
        found = inner;
    }
    // A link in a link's text (`[a [[note]] b](url)`, an autolink) is the
    // one under the cursor. One level only: links do not nest, and a picture
    // in the text is the outer link's (the README badge).
    if found.kind == Inline::Link && found.inner.contains(&col) {
        let off = found.inner.start;
        let inner = scan_chars(&chars[found.inner.clone()], cfg)
            .into_iter()
            .map(|s| s.shifted(off))
            .find(|s| s.outer.contains(&col) && matches!(s.kind, Inline::WikiLink | Inline::Autolink));
        if let Some(s) = inner {
            return Some(s);
        }
    }
    Some(found)
}

/// What a link span points AT — the note name or URL, never the display text.
///
/// Recovered from the line rather than stored on the span. `InlineSpan` is
/// built for every construct on every visible line, and a destination is read
/// only when someone follows a link; a third `Range` on the struct would cost
/// that on every frame to serve one keystroke.
///
/// `None` for a span that is not a link, and for a link whose destination is
/// empty — `[text]()` points nowhere.
pub fn target_of(span: &InlineSpan, line: &str) -> Option<String> {
    let out = match span.kind {
        Inline::WikiLink => line
            .chars()
            .skip(span.inner.start)
            .take(span.inner.len())
            .collect::<String>(),
        _ => destination(span, line)?.0,
    };
    let out = out.trim().to_string();
    (!out.is_empty()).then_some(out)
}

/// The address and title of a `[text](…)` / `![alt](…)` link or an autolink:
/// `(url, Some(title))` for `[a](url "title")`, `(url, None)` without one.
///
/// The `(…)` part is read as CommonMark writes it: `url`, `url "title"`,
/// `url 'title'`, `url (title)`, or `<url>` with any of those after it; a
/// backslash before punctuation is dropped from both. What does not fit that
/// shape — `[a](my note.md)`, a path with spaces — is all address, as before.
/// An autolink's address is its body, without any `<…>`.
///
/// `None` for a span of another kind (a `[[wiki link]]` names a note, not an
/// address). The address may be empty: `[text]()`.
pub fn destination(span: &InlineSpan, line: &str) -> Option<(String, Option<String>)> {
    let chars: Vec<char> = line.chars().collect();
    match span.kind {
        // `](` closes the body; the last char of the span is the `)`.
        Inline::Link | Inline::Image => {
            let raw = chars.get(span.inner.end + 2..span.outer.end.checked_sub(1)?)?;
            Some(split_destination(raw))
        }
        Inline::Autolink => Some((chars.get(span.inner.clone())?.iter().collect(), None)),
        _ => None,
    }
}

/// `url "title"` → (url, title), for what sits between `](` and `)`.
fn split_destination(raw: &[char]) -> (String, Option<String>) {
    let whole = || (unescape(raw).trim().to_string(), None);
    let start = raw.iter().take_while(|c| c.is_whitespace()).count();
    let Some(url_end) = dest_end(raw, start) else {
        return whole();
    };
    let rest = raw[url_end..].iter().skip_while(|c| c.is_whitespace()).count();
    let rest = &raw[raw.len() - rest..];
    let title = if rest.is_empty() {
        None
    } else {
        match title_end(rest, 0) {
            Some(end) if rest[end..].iter().all(|c| c.is_whitespace()) => {
                Some(unescape(&rest[1..end - 1]))
            }
            _ => return whole(),
        }
    };
    let url = &raw[start..url_end];
    let url = match url.first() {
        Some('<') => &url[1..url.len() - 1],
        _ => url,
    };
    (unescape(url), title)
}

/// Where the address that starts at `from` ends (exclusive): past the `>` of
/// a `<…>` address, else at whitespace or at the `)` that would bring the
/// paren count below zero. `None` for a `<` with no `>`.
fn dest_end(chars: &[char], from: usize) -> Option<usize> {
    if chars.get(from) == Some(&'<') {
        let mut j = from + 1;
        while j < chars.len() {
            match chars[j] {
                '\\' => j += 1,
                '<' => return None,
                '>' => return Some(j + 1),
                _ => {}
            }
            j += 1;
        }
        return None;
    }
    let mut depth = 0usize;
    let mut j = from;
    while j < chars.len() {
        match chars[j] {
            '\\' => j += 1,
            '(' => depth += 1,
            ')' if depth == 0 => return Some(j),
            ')' => depth -= 1,
            c if c.is_whitespace() => return Some(j),
            _ => {}
        }
        j += 1;
    }
    Some(chars.len().min(j))
}

/// A title starting at `from` — `"…"`, `'…'` or `(…)` — and the index just
/// past its closing mark. `None` if `from` opens no title or it never closes.
fn title_end(chars: &[char], from: usize) -> Option<usize> {
    let close = match chars.get(from)? {
        '"' => '"',
        '\'' => '\'',
        '(' => ')',
        _ => return None,
    };
    let mut j = from + 1;
    while j < chars.len() {
        match chars[j] {
            '\\' => j += 1,
            '(' if close == ')' => return None,
            c if c == close => return Some(j + 1),
            _ => {}
        }
        j += 1;
    }
    None
}

/// Drop the backslash from `\(` and every other escaped ASCII punctuation.
fn unescape(chars: &[char]) -> String {
    let mut out = String::new();
    let mut j = 0;
    while j < chars.len() {
        if chars[j] == '\\' && chars.get(j + 1).is_some_and(|c| c.is_ascii_punctuation()) {
            j += 1;
        }
        out.push(chars[j]);
        j += 1;
    }
    out
}

// ---------------------------------------------------------------- scan helpers

/// Run length of `ch` starting at `i`.
fn run_len(chars: &[char], i: usize, ch: char) -> usize {
    let mut n = 0;
    while chars.get(i + n) == Some(&ch) {
        n += 1;
    }
    n
}

/// First index at/after `from` beginning a run of at least `n` of `ch`.
fn find_delim(chars: &[char], from: usize, ch: char, n: usize) -> Option<usize> {
    let mut j = from;
    while j < chars.len() {
        if chars[j] == ch && run_len(chars, j, ch) >= n {
            return Some(j);
        }
        j += 1;
    }
    None
}

/// Whether the run of `ch` at `i`, `run` long, may open a span: something
/// other than whitespace follows it, and a `_` run is not inside a word
/// (`snake_case`, `a__b__`).
fn can_open(chars: &[char], i: usize, run: usize, ch: char) -> bool {
    let Some(next) = chars.get(i + run) else {
        return false;
    };
    if next.is_whitespace() {
        return false;
    }
    if ch == '_' && i > 0 && (chars[i - 1].is_alphanumeric() || chars[i - 1] == '_') {
        return false;
    }
    true
}

fn all_blank(chars: &[char], range: Range<usize>) -> bool {
    chars[range].iter().all(|c| c.is_whitespace())
}

fn starts_with(chars: &[char], i: usize, pat: &str) -> bool {
    pat.chars()
        .enumerate()
        .all(|(k, pc)| chars.get(i + k) == Some(&pc))
}

fn escape_at(chars: &[char], i: usize) -> Option<InlineSpan> {
    let next = *chars.get(i + 1)?;
    if next.is_ascii_punctuation() {
        Some(InlineSpan {
            kind: Inline::Escape,
            outer: i..i + 2,
            inner: i + 1..i + 2,
        })
    } else {
        None
    }
}

fn code_at(chars: &[char], i: usize) -> Option<InlineSpan> {
    let r = run_len(chars, i, '`');
    let open_end = i + r;
    let close = find_delim(chars, open_end, '`', r)?;
    if close <= open_end {
        return None;
    }
    // Paired padding lets the body begin or end with a literal backtick
    // without joining the delimiter run.
    let pad = usize::from(close - open_end > 2
        && chars[open_end] == ' ' && chars[close - 1] == ' '
        && (chars[open_end + 1] == '`' || chars[close - 2] == '`'));
    Some(InlineSpan {
        kind: Inline::Code,
        outer: i..close + r,
        inner: open_end + pad..close - pad,
    })
}

fn latex_at(chars: &[char], i: usize) -> Option<InlineSpan> {
    // Pandoc rule: opening $ must be immediately followed by a non-whitespace character.
    let next_char = chars.get(i + 1)?;
    if next_char.is_whitespace() || *next_char == '$' {
        return None;
    }

    let mut j = i + 1;
    while j < chars.len() {
        // `\$` is a dollar sign inside the math, not its end.
        if chars[j] == '$' && !is_escaped(chars, j) {
            // Pandoc rule: closing $ must be preceded by a non-whitespace character
            // and must NOT be followed by an ASCII digit.
            let prev_char = chars[j - 1];
            if prev_char.is_whitespace() {
                return None;
            }
            if let Some(after) = chars.get(j + 1) {
                if after.is_ascii_digit() {
                    return None;
                }
            }
            return (j > i + 1).then_some(InlineSpan {
                kind: Inline::Latex,
                outer: i..j + 1,
                inner: i + 1..j,
            });
        }
        j += 1;
    }
    None
}

/// Whether the character at `i` is escaped: an odd run of backslashes sits
/// right before it (`\$` is, `\\$` is not).
pub(crate) fn is_escaped(chars: &[char], i: usize) -> bool {
    chars[..i].iter().rev().take_while(|c| **c == '\\').count() % 2 == 1
}

fn latex_delimited_at(chars: &[char], i: usize) -> Option<InlineSpan> {
    let mut j = i + 2;
    while j < chars.len() {
        if chars[j] == '$' && chars.get(j + 1) == Some(&'$') && !is_escaped(chars, j) {
            return (j > i + 2).then_some(InlineSpan {
                kind: Inline::Latex,
                outer: i..j + 2,
                inner: i + 2..j,
            });
        }
        j += 1;
    }
    None
}

/// `[[target]]`, up to the first `]]`.
///
/// `memo` is the first `]]` at or after where it last looked (the line's
/// length when there is none). The scan only moves right, so the answer holds
/// until it passes it; a line of 100,000 `[` walked to its end at each one.
fn wiki_at(chars: &[char], i: usize, memo: &mut Option<usize>) -> Option<InlineSpan> {
    let text_start = i + 2;
    let close = match *memo {
        Some(c) if c >= text_start => c,
        _ => {
            let mut j = text_start;
            while j + 1 < chars.len() && !(chars[j] == ']' && chars[j + 1] == ']') {
                j += 1;
            }
            let c = if j + 1 < chars.len() { j } else { chars.len() };
            *memo = Some(c);
            c
        }
    };
    (close < chars.len()).then(|| InlineSpan {
        kind: Inline::WikiLink,
        outer: i..close + 2,
        inner: text_start..close,
    })
}

/// `#tag` at a word boundary. A purely numeric tag (`#123`) is rejected, as in
/// Obsidian.
fn tag_at(chars: &[char], i: usize) -> Option<InlineSpan> {
    if i > 0 && !chars[i - 1].is_whitespace() {
        return None;
    }
    let start = i + 1;
    let first = *chars.get(start)?;
    if !(first.is_alphanumeric() || first == '_') {
        return None;
    }
    let mut j = start;
    while j < chars.len() && (chars[j].is_alphanumeric() || matches!(chars[j], '_' | '-' | '/')) {
        j += 1;
    }
    if !chars[start..j].iter().any(|c| c.is_alphabetic() || *c == '_') {
        return None;
    }
    Some(InlineSpan {
        kind: Inline::Tag,
        outer: i..j,
        inner: start..j,
    })
}

/// A bare `http://` / `https://` URL, ending at whitespace or a closing
/// bracket, with trailing sentence punctuation trimmed off.
fn autolink_at(chars: &[char], i: usize) -> Option<InlineSpan> {
    let scheme = if starts_with(chars, i, "https://") {
        8
    } else if starts_with(chars, i, "http://") {
        7
    } else {
        return None;
    };
    let mut j = i + scheme;
    while j < chars.len()
        && !chars[j].is_whitespace()
        && !matches!(chars[j], '<' | '>' | '"' | '\'' | '`' | ')' | ']' | '}')
    {
        j += 1;
    }
    // `*`, `_` and `~` too, as GitHub does: an address is read before the
    // emphasis around it, and `**https://x.y**` must leave its stars.
    while j > i + scheme && matches!(chars[j - 1], '.' | ',' | ';' | ':' | '!' | '?' | '*' | '_' | '~') {
        j -= 1;
    }
    if j <= i + scheme {
        return None;
    }
    Some(InlineSpan {
        kind: Inline::Autolink,
        outer: i..j,
        inner: i..j,
    })
}

/// `<https://…>`: the angle brackets are markers, the address is the body.
/// No whitespace and no `<` inside, as in CommonMark.
fn angle_autolink_at(chars: &[char], i: usize) -> Option<InlineSpan> {
    let start = i + 1;
    let scheme = if starts_with(chars, start, "https://") {
        8
    } else if starts_with(chars, start, "http://") {
        7
    } else {
        return None;
    };
    let mut j = start + scheme;
    while j < chars.len() && chars[j] != '>' {
        if chars[j].is_whitespace() || chars[j] == '<' {
            return None;
        }
        j += 1;
    }
    if j >= chars.len() || j == start + scheme {
        return None;
    }
    Some(InlineSpan {
        kind: Inline::Autolink,
        outer: i..j + 1,
        inner: start..j,
    })
}

// ---------------------------------------------------------------------- styling

/// Flatten inline spans into a gap-free, non-overlapping cover of `base.range`.
///
/// Each span contributes up to three pieces: a dimmed leading marker, the
/// kind-styled body, and a dimmed trailing marker. Gaps between spans keep the
/// block `base` style. Spans not fully inside the region are ignored. A link's
/// or an emphasis's body is itself covered by the spans `scan_styled` lists
/// after it.
///
/// The cover goes onto the end of `out`, for a line `len` chars long: a long
/// line's is not built in one vector to be copied into another.
pub fn to_styled(len: usize, spans: &[InlineSpan], base: &StyledSpan, theme: &Theme, out: &mut Vec<StyledSpan>) {
    let region = base.range.start..base.range.end.min(len);
    cover(spans, region, base.style, false, theme, out);
}

/// `to_styled` over `region` in the style `base`. The spans a link's text or
/// an emphasis holds (`scan_styled` lists them after it) cover that body, in
/// styles layered over the outer one's: in a link (`in_link`, at any depth)
/// they keep its color, so a bold word or a code span there still reads as a
/// link, while a link in bold takes the link's color and stays bold.
fn cover(
    spans: &[InlineSpan],
    region: Range<usize>,
    base: Style,
    in_link: bool,
    theme: &Theme,
    out: &mut Vec<StyledSpan>,
) {
    let marker = marker_style(theme);
    let mut cursor = region.start;
    let mut k = 0;
    while k < spans.len() {
        let sp = &spans[k];
        k += 1;
        if sp.outer.start < cursor || sp.outer.start < region.start || sp.outer.end > region.end {
            continue;
        }
        if sp.outer.start > cursor {
            out.push(StyledSpan {
                range: cursor..sp.outer.start,
                style: base,
            });
        }
        if sp.inner.start > sp.outer.start {
            out.push(StyledSpan {
                range: sp.outer.start..sp.inner.start,
                style: marker,
            });
        }
        let mut body = body_style(sp.kind, base, theme);
        if in_link {
            body.fg = base.fg;
        }
        let held = spans[k..]
            .iter()
            .take_while(|s| sp.inner.start <= s.outer.start && s.outer.start < sp.inner.end)
            .count();
        if held > 0 {
            cover(&spans[k..k + held], sp.inner.clone(), body, in_link || sp.kind == Inline::Link, theme, out);
            k += held;
        } else if sp.inner.end > sp.inner.start {
            out.push(StyledSpan {
                range: sp.inner.clone(),
                style: body,
            });
        }
        if sp.outer.end > sp.inner.end {
            out.push(StyledSpan {
                range: sp.inner.end..sp.outer.end,
                style: marker,
            });
        }
        cursor = sp.outer.end;
    }
    if cursor < region.end {
        out.push(StyledSpan {
            range: cursor..region.end,
            style: base,
        });
    }
}

fn marker_style(theme: &Theme) -> Style {
    Style {
        fg: theme.text_dim,
        bg: Color::None,
        attrs: Attrs {
            dim: theme.dim_markers,
            ..Attrs::default()
        },
    }
}

/// A construct's body style, layered over the block's base style.
fn body_style(kind: Inline, base: Style, theme: &Theme) -> Style {
    let mut s = base;
    match kind {
        Inline::Bold => {
            s.fg = theme.bold;
            s.attrs.bold = theme.bold_attr;
        }
        Inline::Italic => {
            s.fg = theme.italic;
            s.attrs.italic = theme.italic_attr;
        }
        Inline::BoldItalic => {
            s.fg = theme.bold;
            s.attrs.bold = theme.bold_attr;
            s.attrs.italic = theme.italic_attr;
        }
        Inline::Strikethrough => {
            s.fg = theme.strikethrough;
            s.attrs.strikethrough = true;
        }
        Inline::Highlight => s.bg = theme.highlight_bg,
        Inline::Code => {
            s.fg = theme.code;
            s.bg = theme.code_bg;
        }
        Inline::Link | Inline::Image | Inline::Autolink => {
            s.fg = theme.link;
            s.attrs.underline = theme.link_underline;
        }
        Inline::WikiLink => {
            s.fg = theme.wiki_link;
            s.attrs.underline = theme.link_underline;
        }
        Inline::Tag => {
            s.fg = theme.tag;
            s.bg = theme.tag_bg;
        }
        Inline::Latex => {
            s.fg = theme.code;
            s.bg = theme.code_bg;
        }
        // The backslash is the marker; the escaped char shows in the base style.
        Inline::Escape => {}
    }
    // A glyph on a highlight in the highlight's own slot (a heading or bold
    // colour on an indexed terminal) takes the highlight's foreground.
    if s.bg == theme.highlight_bg && s.fg == s.bg && theme.highlight_fg != Color::None {
        s.fg = theme.highlight_fg;
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    /// [`to_styled`] over a whole line, into a vector of its own.
    fn styled_line(line: &str, spans: &[InlineSpan], base: &StyledSpan, theme: &Theme) -> Vec<StyledSpan> {
        let mut out = Vec::new();
        to_styled(line.chars().count(), spans, base, theme, &mut out);
        out
    }

    fn md() -> MarkdownConfig {
        MarkdownConfig::default()
    }

    /// Char-slice of a span's outer/inner, for readable assertions.
    fn text(line: &str, r: &Range<usize>) -> String {
        line.chars().skip(r.start).take(r.end - r.start).collect()
    }

    fn only(line: &str) -> InlineSpan {
        let mut v = scan(line, &md());
        assert_eq!(v.len(), 1, "expected exactly one span in {line:?}");
        v.pop().unwrap()
    }

    #[test]
    fn emphasis_variants() {
        let s = only("a **bold** b");
        assert_eq!(s.kind, Inline::Bold);
        assert_eq!(text("a **bold** b", &s.inner), "bold");
        assert_eq!(text("a **bold** b", &s.outer), "**bold**");

        assert_eq!(only("*i*").kind, Inline::Italic);
        assert_eq!(only("***x***").kind, Inline::BoldItalic);
        assert_eq!(only("~~gone~~").kind, Inline::Strikethrough);
        assert_eq!(only("==hi==").kind, Inline::Highlight);
    }

    /// A delimiter run opens only when no space follows it and closes only
    /// when no space precedes it, so arithmetic stays plain.
    #[test]
    fn spaced_markers_do_not_emphasise() {
        assert!(scan("2 * 3 * 4 = 24", &md()).is_empty());
        assert!(scan("a ** b ** c", &md()).is_empty());
        assert!(scan("x *** y *** z", &md()).is_empty());
        assert!(scan("a ~~ b ~~ c", &md()).is_empty());
        assert!(scan("a == b == c", &md()).is_empty());
        assert!(scan("*a *", &md()).is_empty());
        assert!(scan("* a*", &md()).is_empty());
        // A closer that fails the rule is skipped whole, not split.
        assert!(scan("*a **", &md()).is_empty());
        // ... and the scan goes on to a closer that passes.
        let line = "*a * b*";
        let s = only(line);
        assert_eq!((s.kind, text(line, &s.inner)), (Inline::Italic, "a * b".into()));
        // Unchanged forms.
        assert_eq!(only("*a*").kind, Inline::Italic);
        assert_eq!(only("**a**").kind, Inline::Bold);
        let line = "a*b*c";
        let s = only(line);
        assert_eq!((s.kind, text(line, &s.inner)), (Inline::Italic, "b".into()));
        let line = "**a*b*c**";
        let s = only(line);
        assert_eq!((s.kind, text(line, &s.inner)), (Inline::Bold, "a*b*c".into()));
        let line = "***both*** and **x**";
        let v = scan(line, &md());
        assert_eq!(v.iter().map(|s| s.kind).collect::<Vec<_>>(), [Inline::BoldItalic, Inline::Bold]);
        // A list marker's `* ` never opens emphasis.
        let line = "* item with *it*";
        let s = only(line);
        assert_eq!(text(line, &s.outer), "*it*");
        assert!(scan("* item * more", &md()).is_empty());
    }

    /// `_` and `__` emphasise like `*` and `**`, but never inside a word.
    #[test]
    fn underscore_emphasis() {
        let line = "an _italic_ and __bold__ word";
        let v = scan(line, &md());
        assert_eq!(v.len(), 2);
        assert_eq!((v[0].kind, text(line, &v[0].inner)), (Inline::Italic, "italic".into()));
        assert_eq!((v[1].kind, text(line, &v[1].inner)), (Inline::Bold, "bold".into()));
        assert_eq!(only("_a_").kind, Inline::Italic);
        assert_eq!(only("__a__").kind, Inline::Bold);
        assert_eq!(only("___a___").kind, Inline::BoldItalic);
        assert_eq!(only("__init__").kind, Inline::Bold);
        let line = "(_a_), _b_.";
        let v = scan(line, &md());
        assert_eq!(v.iter().map(|s| text(line, &s.inner)).collect::<Vec<_>>(), ["a", "b"]);
        for plain in [
            "snake_case_name",
            "a_b_c",
            "a__b__c",
            "a__b__",
            "_a_b",
            "_ a _",
            "x _ y _ z",
            "file_name.md and other_name.md",
            "see example.com/a_b_c and x_y_z",
        ] {
            assert!(scan(plain, &md()).is_empty(), "{plain:?}");
        }
        // An escaped `_` does not close.
        let kinds: Vec<Inline> = scan("_a\\_", &md()).iter().map(|s| s.kind).collect();
        assert_eq!(kinds, [Inline::Escape]);
        // The address of a URL is one span; its underscores open nothing.
        let line = "https://x.org/a_b_c_ and _d_";
        let v = scan(line, &md());
        assert_eq!(v.iter().map(|s| s.kind).collect::<Vec<_>>(), [Inline::Autolink, Inline::Italic]);
    }

    #[test]
    fn unbalanced_markers_are_plain() {
        // The whole point: half-typed constructs never produce a span.
        assert!(scan("a **bold", &md()).is_empty());
        assert!(scan("just * one", &md()).is_empty());
        assert!(scan("`unclosed", &md()).is_empty());
        assert!(scan("** **", &md()).is_empty()); // blank inner
    }

    #[test]
    fn code_is_literal_inside() {
        let s = only("call `f(*x*)` now");
        assert_eq!(s.kind, Inline::Code);
        assert_eq!(text("call `f(*x*)` now", &s.inner), "f(*x*)");
        // The `*x*` inside the code span is not separately parsed.
        assert_eq!(scan("call `f(*x*)` now", &md()).len(), 1);
    }

    #[test]
    fn links_images_wikis() {
        let s = only("see [text](http://x.y)");
        assert_eq!(s.kind, Inline::Link);
        assert_eq!(text("see [text](http://x.y)", &s.inner), "text");

        let img = only("![alt](p.png)");
        assert_eq!(img.kind, Inline::Image);
        assert_eq!(text("![alt](p.png)", &img.inner), "alt");

        let w = only("a [[Note Name]] b");
        assert_eq!(w.kind, Inline::WikiLink);
        assert_eq!(text("a [[Note Name]] b", &w.inner), "Note Name");
    }

    /// The kinds and texts of a line's spans, for whole-line assertions.
    fn kinds(line: &str, cfg: &MarkdownConfig) -> Vec<(Inline, String)> {
        scan(line, cfg).iter().map(|s| (s.kind, text(line, &s.outer))).collect()
    }

    /// A link's text may hold brackets, as CommonMark allows: an image (the
    /// README badge), a `[[wiki link]]`, balanced or escaped brackets, and a
    /// `]` inside a code span. The closing `]` is the one that balances.
    #[test]
    fn link_text_may_hold_brackets() {
        let cases = [
            ("[![badge](x.png)](https://ci.example/b)", "![badge](x.png)", "https://ci.example/b"),
            ("[a [[wiki]] b](url)", "a [[wiki]] b", "url"),
            ("[a [b] c](u)", "a [b] c", "u"),
            ("[a [b [c] d] e](u)", "a [b [c] d] e", "u"),
            ("[a \\] b](u)", "a \\] b", "u"),
            ("[a \\[ b](u)", "a \\[ b", "u"),
            ("[a `]` b](u)", "a `]` b", "u"),
            ("[a ``x]`` b](u)", "a ``x]`` b", "u"),
            ("![a [b] c](p.png)", "a [b] c", "p.png"),
        ];
        for (line, body, url) in cases {
            let spans = scan(line, &md());
            assert_eq!(spans.len(), 1, "{line}");
            let s = &spans[0];
            assert!(matches!(s.kind, Inline::Link | Inline::Image), "{line}");
            assert_eq!(s.outer, 0..line.chars().count(), "{line}");
            assert_eq!(text(line, &s.inner), body, "{line}");
            assert_eq!(target_of(s, line).as_deref(), Some(url), "{line}");
        }
        // The same with wiki links off: `[[w]]` is only brackets then.
        let cfg = MarkdownConfig { wiki_links: false, ..md() };
        assert_eq!(kinds("[a [[w]] b](u)", &cfg), [(Inline::Link, "[a [[w]] b](u)".into())]);
    }

    /// A bracket that does not balance stays text, and a link inside a
    /// link's text wins over the outer one (CommonMark: links do not nest).
    #[test]
    fn unbalanced_or_nested_link_brackets() {
        let cfg = md();
        // An extra `[` before a link: only the link is one.
        assert_eq!(kinds("[a [b](u)", &cfg), [(Inline::Link, "[b](u)".into())]);
        // An extra `]` closes the text early, and `] b](u)` is no link.
        assert!(kinds("[a ] b](u)", &cfg).is_empty());
        // An escaped bracket does not count toward the balance.
        assert!(kinds("[a \\[ b] c](u)", &cfg).iter().all(|k| k.0 != Inline::Link));
        // A `]` in a code span does not close the text, so nothing does.
        assert_eq!(kinds("[a `]`(u)", &cfg), [(Inline::Code, "`]`".into())]);
        // Never closed.
        assert!(kinds("[a [b] c", &cfg).is_empty());
        // A link in a link's text: the inner one is the link.
        assert_eq!(kinds("[a [b](c) d](e)", &cfg), [(Inline::Link, "[b](c)".into())]);
        assert_eq!(kinds("[[a](u)]", &cfg), [(Inline::Link, "[a](u)".into())]);
        // An image may hold a link in its alt text.
        assert_eq!(kinds("![a [b](c)](d)", &cfg), [(Inline::Image, "![a [b](c)](d)".into())]);
        // A wiki link is not a CommonMark link: the outer link keeps it.
        assert_eq!(kinds("[x [[w]]](u)", &cfg), [(Inline::Link, "[x [[w]]](u)".into())]);
        // Where a `[[` opens both, the wiki link is read first, as before.
        assert_eq!(kinds("[[a]](u)", &cfg), [(Inline::WikiLink, "[[a]]".into())]);
    }

    /// What binds tighter than a link is read first, and only that: a wiki
    /// link or math in a link's text is not a link that would end the outer
    /// one, and `![[a]]` is an embed.
    #[test]
    fn links_agree_with_the_rest_of_the_scan() {
        let cfg = md();
        // A code span binds tighter than emphasis and links, as in CommonMark:
        // the backticks pair across the star and the link.
        assert_eq!(kinds("*x `y* [a](b) `z`", &cfg), [(Inline::Code, "`y* [a](b) `".into())]);
        assert_eq!(kinds("[t [[a]](u) more](v)", &cfg), [(Inline::Link, "[t [[a]](u) more](v)".into())]);
        let math = MarkdownConfig { math: true, ..md() };
        assert_eq!(kinds("[a $[b](c)$ d](e)", &math), [(Inline::Link, "[a $[b](c)$ d](e)".into())]);
        assert_eq!(kinds("![[a]](u)", &cfg), [(Inline::WikiLink, "[[a]]".into())]);
        // A `!` the scan took into something else does not make an image:
        // the `[` after it is a plain link.
        assert_eq!(
            kinds("\\![a](u)", &cfg),
            [(Inline::Escape, "\\!".into()), (Inline::Link, "[a](u)".into())]
        );
        // A link binds tighter than emphasis: the star is the link's text.
        assert_eq!(
            kinds("[*](u) and *b*", &cfg),
            [(Inline::Link, "[*](u)".into()), (Inline::Italic, "*b*".into())]
        );
        assert_eq!(kinds("[a *b](c) d*", &cfg), [(Inline::Link, "[a *b](c)".into())]);
        // Emphasis over a `]` that ends no link is still emphasis.
        assert_eq!(kinds("[note *a]b* x", &cfg), [(Inline::Italic, "*a]b*".into())]);
    }

    /// Links are resolved before emphasis, which then pairs in the text
    /// around them: it may hold a whole link or code span, but never opens or
    /// closes inside one.
    #[test]
    fn emphasis_pairs_around_links() {
        let cfg = md();
        // The outer `[` is text (a link is inside it), so the star after the
        // inner link pairs with the one past `](y)`.
        assert_eq!(
            kinds("[a [b](c) *x](y)*", &cfg),
            [(Inline::Link, "[b](c)".into()), (Inline::Italic, "*x](y)*".into())]
        );
        // Emphasis holding a link: one flat span, the emphasis; export reads
        // its text again and finds the link.
        assert_eq!(kinds("[draft *see [docs](u) now*", &cfg), [(Inline::Italic, "*see [docs](u) now*".into())]);
        assert_eq!(kinds("**see [docs](u)**", &cfg), [(Inline::Bold, "**see [docs](u)**".into())]);
        assert_eq!(kinds("[x *a [b](c) d* y](z)", &cfg), [(Inline::Italic, "*a [b](c) d*".into())]);
        // A `]` with no `(` after it ends a link's text without making one,
        // and emphasis runs over it.
        assert_eq!(kinds("[a *b] c* d](u)", &cfg), [(Inline::Italic, "*b] c*".into())]);
        assert_eq!(kinds("[a **b] c** d](u) e", &cfg), [(Inline::Bold, "**b] c**".into())]);
        // A `](` in a code span ends nothing.
        assert_eq!(kinds("[a *b `](` c* d", &cfg), [(Inline::Italic, "*b `](` c*".into())]);
        // A star inside a link or a code span does not close emphasis.
        assert_eq!(kinds("*a [b*](u) c*", &cfg), [(Inline::Italic, "*a [b*](u) c*".into())]);
        assert_eq!(kinds("*a `*` b*", &cfg), [(Inline::Italic, "*a `*` b*".into())]);
        // A bare address does not take the emphasis marks around it.
        assert_eq!(kinds("**https://x.y**", &cfg), [(Inline::Bold, "**https://x.y**".into())]);
        assert_eq!(kinds("*see https://x.y/a_b*", &cfg), [(Inline::Italic, "*see https://x.y/a_b*".into())]);
    }

    /// The tables `Parens` keeps close a `(…)` exactly where walking the line
    /// would: random lines over the characters an address is made of.
    #[test]
    fn paren_tables_close_where_a_walk_would() {
        fn walk_balanced(chars: &[char], from: usize) -> Option<usize> {
            let mut depth = 0usize;
            let mut j = from;
            while j < chars.len() {
                match chars[j] {
                    '\\' => j += 1,
                    '(' => depth += 1,
                    ')' if depth == 0 => return Some(j),
                    ')' => depth -= 1,
                    _ => {}
                }
                j += 1;
            }
            None
        }
        fn walk_close(chars: &[char], from: usize) -> Option<usize> {
            let skip_ws = |mut j: usize| {
                while chars.get(j).is_some_and(|c| c.is_whitespace()) {
                    j += 1;
                }
                j
            };
            let well_formed = || {
                let j = dest_end(chars, skip_ws(from))?;
                let mut j = skip_ws(j);
                if chars.get(j) != Some(&')') {
                    j = skip_ws(title_end(chars, j)?);
                }
                (chars.get(j) == Some(&')')).then_some(j)
            };
            well_formed()
                .or_else(|| walk_balanced(chars, from))
                .or_else(|| (from..chars.len()).find(|&j| chars[j] == ')'))
        }
        let alphabet: Vec<char> = "()\\ \"'<>ab".chars().collect();
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        for _ in 0..20_000 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let n = (seed % 32) as usize;
            let mut chars = Vec::new();
            for _ in 0..n {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                chars.push(alphabet[(seed % alphabet.len() as u64) as usize]);
            }
            let mut parens = Parens::new(&chars);
            for from in 0..=chars.len() {
                // A `(…)` starts after `](`: never right after a backslash.
                if from > 0 && chars[from - 1] == '\\' {
                    continue;
                }
                assert_eq!(parens.link_close(&chars, from), walk_close(&chars, from), "{chars:?} from {from}");
            }
        }
    }

    #[test]
    fn dense_closes_have_one_position_each() {
        let chars: Vec<char> = "[x](u)".chars().chain(std::iter::repeat_n(')', 65_536)).collect();
        let mut parens = Parens::new(&chars);
        assert_eq!(parens.opens.items.len(), 1);
        assert_eq!(parens.closes.items.len(), 65_537);
        assert!(parens.escaped_closes.items.is_empty());
        assert_eq!(parens.link_close(&chars, 4), Some(5));
    }

    #[test]
    fn successive_links_advance_delimiter_cursors() {
        let chars: Vec<char> = "[x](u) ".repeat(100_000).chars().collect();
        let mut parens = Parens::new(&chars);
        for at in (0..chars.len()).step_by(7) {
            assert_eq!(parens.link_close(&chars, at + 4), Some(at + 5));
        }
        assert_eq!(parens.opens.next, 100_000);
        assert_eq!(parens.closes.next, 99_999);
        assert_eq!(parens.spaces.next, 99_999);
        assert_eq!(tight(&chars, &md()).len(), 100_000);
    }

    /// Bracket matching stays linear: a long line of openers that never
    /// close, or of `](` with no `)`, must not be walked to its end each time.
    /// Timed in a release build only; a debug build prints the times.
    #[test]
    fn a_long_line_of_brackets_scans_fast() {
        let off = MarkdownConfig { wiki_links: false, ..md() };
        let lines = [
            "[".repeat(100_000),
            "![".repeat(50_000),
            "[a]".repeat(33_000),
            "[`".repeat(50_000),
            "[a](".repeat(25_000),
            "[a](()".repeat(16_000),
            format!("[{}](u) a**", "**a ".repeat(25_000)),
            "**a ".repeat(25_000),
            "*a [b](c) ".repeat(10_000),
        ];
        for line in lines {
            for cfg in [md(), off.clone()] {
                let t = std::time::Instant::now();
                let _ = scan(&line, &cfg);
                let took = t.elapsed();
                // CI tests a debug build: ~10 ms there now, ~6 s before.
                let cap = if cfg!(debug_assertions) { 1000 } else { 200 };
                assert!(took < std::time::Duration::from_millis(cap), "{:?}…: {took:?}", &line[..4]);
            }
        }
    }

    #[test]
    fn tags_need_boundaries() {
        let s = only("a #project tag");
        assert_eq!(s.kind, Inline::Tag);
        assert_eq!(text("a #project tag", &s.inner), "project");
        // Mid-word `#` is not a tag; a numeric-only tag is rejected.
        assert!(scan("foo#bar", &md()).is_empty());
        assert!(scan("#123", &md()).is_empty());
    }

    /// The span under the cursor is what a follow command acts on — including
    /// from the `!` of an `![[…]]`, which is NOT inside the span the scanner
    /// emits for it.
    #[test]
    fn span_at_finds_the_link_the_cursor_is_in() {
        let cfg = MarkdownConfig::default();
        let line = "see ![[frag#Head]] and [x](y.md) and https://a.example/b";

        let bang = line.find('!').unwrap();
        assert_eq!(span_at(line, bang, &cfg).unwrap().kind, Inline::WikiLink);
        assert_eq!(span_at(line, bang + 3, &cfg).unwrap().kind, Inline::WikiLink);

        let md = line.find("[x]").unwrap();
        assert_eq!(span_at(line, md + 1, &cfg).unwrap().kind, Inline::Link);

        let url = line.find("https").unwrap();
        assert_eq!(span_at(line, url + 2, &cfg).unwrap().kind, Inline::Autolink);

        assert!(span_at(line, 1, &cfg).is_none(), "plain prose is not a link");

        // A wiki link or address in a link's text is the one followed; the
        // badge's picture follows the outer link.
        let line = "[a [[note]] b https://c.d/e](https://x.y)";
        let at = |s: &str| span_at(line, line.find(s).unwrap(), &cfg).and_then(|sp| target_of(&sp, line));
        assert_eq!(at("note").as_deref(), Some("note"));
        assert_eq!(at("c.d").as_deref(), Some("https://c.d/e"));
        assert_eq!(at(" b ").as_deref(), Some("https://x.y"));
        let line = "[![ci](b.svg)](https://x.y)";
        assert_eq!(target_of(&span_at(line, 3, &cfg).unwrap(), line).as_deref(), Some("https://x.y"));
    }

    /// Emphasis holds a link whole in the scan, so the link under the cursor
    /// is found by reading the emphasis again, however deep.
    #[test]
    fn span_at_finds_a_link_inside_emphasis() {
        let cfg = MarkdownConfig::default();
        let at = |line: &str, s: &str| {
            let span = span_at(line, line.find(s).unwrap(), &cfg)?;
            Some((span.kind, target_of(&span, line)))
        };
        let line = "**see [docs](u)**";
        assert_eq!(at(line, "docs"), Some((Inline::Link, Some("u".into()))));
        assert_eq!(at(line, "](u"), Some((Inline::Link, Some("u".into()))));
        // Off the link, the emphasis is the span, and it points nowhere.
        assert_eq!(at(line, "see"), Some((Inline::Bold, None)));
        assert_eq!(at(line, "**s"), Some((Inline::Bold, None)));
        assert_eq!(at("_a [b](u)_", "b"), Some((Inline::Link, Some("u".into()))));
        assert_eq!(at("~~old [[note]]~~", "note"), Some((Inline::WikiLink, Some("note".into()))));
        assert_eq!(at("==see https://x.y now==", "x.y"), Some((Inline::Autolink, Some("https://x.y".into()))));
        // The embed's bang, inside emphasis.
        assert_eq!(at("**![[note]]**", "!"), Some((Inline::WikiLink, Some("note".into()))));
        // Emphasis in emphasis, and a wiki link in a link's text in emphasis.
        assert_eq!(at("==a **b [c](u) d** e==", "c"), Some((Inline::Link, Some("u".into()))));
        assert_eq!(at("*a [b [[n]] c](u)*", "n]"), Some((Inline::WikiLink, Some("n".into()))));
        assert_eq!(at("*a [b [[n]] c](u)*", "c]"), Some((Inline::Link, Some("u".into()))));
        // A code span, an escape or a tag in a link's text is the link's.
        for word in ["make", "\\*", "tag", "#"] {
            assert_eq!(at("see [run `make` \\* #tag](u)", word), Some((Inline::Link, Some("u".into()))), "{word}");
        }
    }

    /// `scan_styled` adds what a link's text holds, but links, right after
    /// the link; `scan`, which export reads, stays flat.
    #[test]
    fn scan_styled_reads_a_links_text() {
        let cfg = md();
        let styled = |line: &str| -> Vec<(Inline, String)> {
            scan_styled(line, &cfg).iter().map(|s| (s.kind, text(line, &s.outer))).collect()
        };
        let line = "a [**see** ~~old~~ ==new== _x_](u) *b*";
        assert_eq!(
            styled(line),
            [
                (Inline::Link, "[**see** ~~old~~ ==new== _x_](u)".into()),
                (Inline::Bold, "**see**".into()),
                (Inline::Strikethrough, "~~old~~".into()),
                (Inline::Highlight, "==new==".into()),
                (Inline::Italic, "_x_".into()),
                (Inline::Italic, "*b*".into()),
            ]
        );
        assert_eq!(kinds(line, &cfg), [(Inline::Link, "[**see** ~~old~~ ==new== _x_](u)".into()), (Inline::Italic, "*b*".into())]);
        // The spans are where they are in the line, not in the text.
        let sp = &scan_styled(line, &cfg)[1];
        assert_eq!((sp.outer.clone(), sp.inner.clone()), (3..10, 5..8));
        // Code spans, escapes, tags and math as at the top level, but no
        // wiki link, address or picture: links do not nest.
        assert_eq!(
            styled(r"[`*a*` \* #t $x$ [[n]] https://x.y](u)"),
            [
                (Inline::Link, r"[`*a*` \* #t $x$ [[n]] https://x.y](u)".into()),
                (Inline::Code, "`*a*`".into()),
                (Inline::Escape, r"\*".into()),
                (Inline::Tag, "#t".into()),
                (Inline::Latex, "$x$".into()),
            ]
        );
        // An escaped marker in the text is not one.
        assert_eq!(
            styled(r"[\*a* `b`](u)"),
            [(Inline::Link, r"[\*a* `b`](u)".into()), (Inline::Escape, r"\*".into()), (Inline::Code, "`b`".into())]
        );
        // Emphasis in the text is not read for code or emphasis, as at the
        // top level.
        assert_eq!(styled("[**a `b` _c_**](u)"), [(Inline::Link, "[**a `b` _c_**](u)".into()), (Inline::Bold, "**a `b` _c_**".into())]);
        assert_eq!(styled("![**a**](x.png)"), [(Inline::Image, "![**a**](x.png)".into())]);
        assert_eq!(
            styled("[![**a**](b.svg) *c*](u)"),
            [(Inline::Link, "[![**a**](b.svg) *c*](u)".into()), (Inline::Italic, "*c*".into())]
        );
        // A marker in the text pairs only in the text.
        assert_eq!(styled("[a *b](u) c*"), [(Inline::Link, "[a *b](u)".into())]);
        // Emphasis holding a link lists the link after it, then what the
        // link's text holds, but no further: emphasis there is not read for
        // links.
        assert_eq!(
            styled("**see [*docs* `x` *[[n]]*](u)**"),
            [
                (Inline::Bold, "**see [*docs* `x` *[[n]]*](u)**".into()),
                (Inline::Link, "[*docs* `x` *[[n]]*](u)".into()),
                (Inline::Italic, "*docs*".into()),
                (Inline::Code, "`x`".into()),
                (Inline::Italic, "*[[n]]*".into()),
            ]
        );
    }

    /// `scan_styled` adds the links in emphasis, `~~` and `==`, right after
    /// it; `scan` keeps the emphasis as one span.
    #[test]
    fn scan_styled_reads_links_in_emphasis() {
        let cfg = md();
        let styled = |line: &str| -> Vec<(Inline, String)> {
            scan_styled(line, &cfg).iter().map(|s| (s.kind, text(line, &s.outer))).collect()
        };
        for (open, close, kind) in [
            ("**", "**", Inline::Bold),
            ("*", "*", Inline::Italic),
            ("_", "_", Inline::Italic),
            ("~~", "~~", Inline::Strikethrough),
            ("==", "==", Inline::Highlight),
            ("***", "***", Inline::BoldItalic),
        ] {
            let line = format!("{open}see [docs](u){close} x");
            assert_eq!(
                styled(&line),
                [(kind, format!("{open}see [docs](u){close}")), (Inline::Link, "[docs](u)".into())],
                "{line:?}"
            );
            assert_eq!(scan(&line, &cfg).len(), 1, "{line:?}");
        }
        // At the start and the end, two in one, and where they are in the line.
        let line = "a **[x](u) and [y](v)** b";
        assert_eq!(
            styled(line),
            [
                (Inline::Bold, "**[x](u) and [y](v)**".into()),
                (Inline::Link, "[x](u)".into()),
                (Inline::Link, "[y](v)".into()),
            ]
        );
        let sp = &scan_styled(line, &cfg)[2];
        assert_eq!((sp.outer.clone(), sp.inner.clone()), (15..21, 16..17));
        // Addresses, wiki links and pictures, but no other span: a code span,
        // a tag or emphasis in emphasis shows as written.
        assert_eq!(
            styled("**a https://x.y <https://z.w> [[n]] ![p](i.png)**"),
            [
                (Inline::Bold, "**a https://x.y <https://z.w> [[n]] ![p](i.png)**".into()),
                (Inline::Autolink, "https://x.y".into()),
                (Inline::Autolink, "<https://z.w>".into()),
                (Inline::WikiLink, "[[n]]".into()),
                (Inline::Image, "![p](i.png)".into()),
            ]
        );
        assert_eq!(styled("**a `[b](u)` #t _c_**"), [(Inline::Bold, "**a `[b](u)` #t _c_**".into())]);
        // A link in emphasis in emphasis is two levels down: not read.
        assert_eq!(styled("==a **[b](u)** c=="), [(Inline::Highlight, "==a **[b](u)** c==".into())]);
    }

    /// A link in emphasis is drawn as a link (its color and underline) with
    /// the emphasis's attributes; its markers are dimmed like any others.
    #[test]
    fn a_link_in_emphasis_is_styled() {
        let theme = Theme::default();
        let marker = marker_style(&theme);
        for (line, kind) in [
            ("**see [docs](u) now**", Inline::Bold),
            ("~~see [docs](u) now~~", Inline::Strikethrough),
            ("==see [docs](u) now==", Inline::Highlight),
        ] {
            let base = StyledSpan { range: 0..line.chars().count(), style: Style::fg(theme.text) };
            let out = styled_line(line, &scan_styled(line, &md()), &base, &theme);
            let at = |s: &str| {
                let c = line.find(s).unwrap();
                out.iter().find(|p| p.range.contains(&c)).unwrap().style
            };
            let outer = body_style(kind, base.style, &theme);
            assert_eq!(at("see"), outer, "{line:?}");
            assert_eq!(at(" now"), outer, "{line:?}");
            assert_eq!(at("[docs"), marker, "{line:?}");
            assert_eq!(at("](u)"), marker, "{line:?}");
            assert_eq!(at("docs"), body_style(Inline::Link, outer, &theme), "{line:?}");
            assert_eq!(at("docs").fg, theme.link, "{line:?}");
            assert_eq!(at("docs").attrs.underline, theme.link_underline, "{line:?}");
        }
        let line = "**[docs](u)**";
        let base = StyledSpan { range: 0..13, style: Style::fg(theme.text) };
        let out = styled_line(line, &scan_styled(line, &md()), &base, &theme);
        assert_eq!(out.iter().map(|p| p.range.clone()).collect::<Vec<_>>(), [0..2, 2..3, 3..7, 7..11, 11..13]);
        assert!(out[2].style.attrs.bold == theme.bold_attr && out[2].style.fg == theme.link);
    }

    /// A link's emphasis is styled over the link's own style, its markers
    /// dimmed like any others.
    #[test]
    fn emphasis_in_a_link_is_styled() {
        let line = "[a **b** ~~c~~](u)";
        let theme = Theme::default();
        let base = StyledSpan { range: 0..line.chars().count(), style: Style::fg(theme.text) };
        let out = styled_line(line, &scan_styled(line, &md()), &base, &theme);
        let at = |s: &str| {
            let c = line.find(s).unwrap();
            out.iter().find(|p| p.range.contains(&c)).unwrap().style
        };
        let marker = marker_style(&theme);
        assert_eq!(at("[a"), marker);
        assert_eq!(at("**b"), marker);
        assert_eq!(at("~~c"), marker);
        assert_eq!(at("](u)"), marker);
        let link = body_style(Inline::Link, base.style, &theme);
        assert_eq!(at("a "), link);
        assert_eq!(at(" ~~"), link);
        // The link's color and underline, with the emphasis's attributes.
        let in_link = |kind| Style { fg: link.fg, ..body_style(kind, link, &theme) };
        assert_eq!(at("b"), in_link(Inline::Bold));
        assert_eq!(at("c"), in_link(Inline::Strikethrough));
        assert!(at("b").attrs.underline == theme.link_underline && at("b").attrs.bold == theme.bold_attr);
        assert!(at("c").attrs.strikethrough && at("c").fg == theme.link);
        assert_eq!(out.iter().map(|p| p.range.clone()).collect::<Vec<_>>(), [0..1, 1..3, 3..5, 5..6, 6..8, 8..9, 9..11, 11..12, 12..14, 14..18]);
    }

    /// A backslash may end a bare address, as an escape does not: a star
    /// after it is escaped, though no escape atom holds it, and closes
    /// nothing.
    #[test]
    fn a_star_after_an_address_ending_in_a_backslash_closes_nothing() {
        let cfg = md();
        assert_eq!(kinds("*a https://x.y\\* b", &cfg), [(Inline::Autolink, "https://x.y\\".into())]);
        assert_eq!(kinds("*a https://x.y\\* b*", &cfg), [(Inline::Italic, "*a https://x.y\\* b*".into())]);
    }

    /// A destination is never the display text.
    #[test]
    fn target_of_reads_the_destination_not_the_label() {
        let cfg = MarkdownConfig::default();
        let cases = [
            ("[[frag#Head]]", "frag#Head"),
            ("![[frag]]", "frag"),
            ("[the label](notes/x.md)", "notes/x.md"),
            ("https://a.example/b", "https://a.example/b"),
        ];
        for (line, want) in cases {
            let span = span_at(line, line.len() / 2, &cfg).unwrap();
            assert_eq!(target_of(&span, line).as_deref(), Some(want), "{line}");
        }
        // A link that points nowhere has no destination to follow.
        let span = span_at("[label]()", 2, &cfg).unwrap();
        assert_eq!(target_of(&span, "[label]()"), None);
    }

    /// An address may hold balanced parentheses, a title, or `<…>`.
    #[test]
    fn link_destinations_balance_parens_and_split_titles() {
        let wiki = "[Rust](https://en.wikipedia.org/wiki/Rust_(programming_language))";
        let s = only(wiki);
        assert_eq!(s.kind, Inline::Link);
        assert_eq!(s.outer, 0..wiki.chars().count(), "the closing `)` belongs to the link");
        assert_eq!(
            target_of(&s, wiki).as_deref(),
            Some("https://en.wikipedia.org/wiki/Rust_(programming_language)")
        );

        let img = r#"![alt](pic.png "title")"#;
        let s = only(img);
        assert_eq!(s.kind, Inline::Image);
        assert_eq!(destination(&s, img), Some(("pic.png".into(), Some("title".into()))));
        assert_eq!(target_of(&s, img).as_deref(), Some("pic.png"));

        let line = "[a](b 'one') [c](d (two)) [e](f \"a (b\")";
        let spans = scan(line, &md());
        let got: Vec<_> = spans.iter().map(|s| destination(s, line).unwrap()).collect();
        assert_eq!(
            got,
            vec![
                ("b".into(), Some("one".into())),
                ("d".into(), Some("two".into())),
                ("f".into(), Some("a (b".into())),
            ]
        );

        // The first `)` still closes a link that has no `(` of its own.
        let line = "[a](b) and (c)";
        let s = only(line);
        assert_eq!(text(line, &s.outer), "[a](b)");
        assert_eq!(target_of(&s, line).as_deref(), Some("b"));

        // `<…>` holds spaces and parentheses; the brackets are not the address.
        let line = "[a](<b c>) x";
        let s = only(line);
        assert_eq!(text(line, &s.outer), "[a](<b c>)");
        assert_eq!(target_of(&s, line).as_deref(), Some("b c"));
        let line = "[a](<b) c> \"t\") x";
        let s = only(line);
        assert_eq!(destination(&s, line), Some(("b) c".into(), Some("t".into()))));

        // Escaped parentheses do not count, and lose their backslash.
        let line = r"[a](b\(c) d)";
        let s = only(line);
        assert_eq!(text(line, &s.outer), r"[a](b\(c)");
        assert_eq!(target_of(&s, line).as_deref(), Some("b(c"));

        // A path with spaces, as people write them, still reads whole.
        let line = "[n](my note.md)";
        assert_eq!(target_of(&only(line), line).as_deref(), Some("my note.md"));
    }

    #[test]
    fn angle_autolink_hides_its_brackets() {
        let line = "see <https://a.b/c_(d)> now";
        let s = only(line);
        assert_eq!(s.kind, Inline::Autolink);
        assert_eq!(text(line, &s.outer), "<https://a.b/c_(d)>");
        assert_eq!(text(line, &s.inner), "https://a.b/c_(d)");
        assert_eq!(target_of(&s, line).as_deref(), Some("https://a.b/c_(d)"));
        assert_eq!(destination(&s, line), Some(("https://a.b/c_(d)".into(), None)));
        // Not an autolink: no scheme, a space, or no closing `>`.
        assert!(scan("<b>x</b>", &md()).is_empty());
        assert_eq!(only("<https://a b>").outer, 1..10, "only the bare URL");
        assert_eq!(only("<https://a.b").outer, 1..12);
    }

    #[test]
    fn autolink_trims_trailing_punctuation() {
        let s = only("visit https://example.com/path.");
        assert_eq!(s.kind, Inline::Autolink);
        assert_eq!(
            text("visit https://example.com/path.", &s.outer),
            "https://example.com/path"
        );
    }

    #[test]
    fn escape_dims_backslash() {
        let s = only(r"a \* b");
        assert_eq!(s.kind, Inline::Escape);
        assert_eq!(text(r"a \* b", &s.outer), r"\*");
        assert_eq!(text(r"a \* b", &s.inner), "*");
    }

    #[test]
    fn config_gates() {
        let mut cfg = md();
        cfg.wiki_links = false;
        cfg.tags = false;
        cfg.highlight = false;
        assert!(scan("[[note]] #tag ==hi==", &cfg).is_empty());
    }

    #[test]
    fn inline_latex_is_detected_when_enabled() {
        let mut cfg = md();
        cfg.math = true;
        let spans = scan("area $x^2$", &cfg);
        assert_eq!(spans.len(), 1);
        let span = &spans[0];
        assert_eq!(span.kind, Inline::Latex);
        assert_eq!(text("area $x^2$", &span.inner), "x^2");
        assert!(scan("$unclosed", &cfg).is_empty());
        let spans_display = scan(r"$$\nabla \cdot \vec{E}$$", &cfg);
        assert_eq!(spans_display.len(), 1);
        let display = &spans_display[0];
        assert_eq!(display.kind, Inline::Latex);
        assert_eq!(
            text(r"$$\nabla \cdot \vec{E}$$", &display.inner),
            r"\nabla \cdot \vec{E}"
        );
        // Pandoc rule tests:
        assert!(scan("costs $5 and $10", &cfg).is_empty());
        assert!(scan("costs $ 5$", &cfg).is_empty());
        assert!(scan("costs $5 $", &cfg).is_empty());
        // \( is an escaped parenthesis, not math:
        assert_eq!(scan(r"area \(x^2\)", &cfg)[0].kind, Inline::Escape);

        // When math is false, $...$ is plain text:
        let mut cfg_off = md();
        cfg_off.math = false;
        assert!(scan("area $x^2$", &cfg_off).is_empty());
    }

    #[test]
    fn spans_never_overlap_and_stay_in_bounds() {
        for line in [
            "**a** `b` [c](d) #e ~~f~~ *g* \\!",
            "[a](b(c)d) (e) [f](g)) ![h](i(j \"k)\")",
            "[a](<b) [c](d) <https://e(f)> <http://>",
            "[a](b\\) c) [d](( [e](f 'g) h",
            "((([x](y((z)))))) <https://a.b)>",
            "[a](b \"c) [d](e)",
            "2 * 3 * 4 _a_ __b__ snake_case *a **b** c*",
            "*a **  _ _x_ y_ __ ___z___ a_b_ _c_d",
        ] {
            let spans = scan(line, &md());
            let len = line.chars().count();
            let mut prev_end = 0;
            for s in &spans {
                assert!(s.outer.start >= prev_end, "overlap at {:?} in {line:?}", s.outer);
                assert!(s.inner.start >= s.outer.start && s.inner.end <= s.outer.end);
                assert!(s.outer.end <= len, "past the end in {line:?}");
                let _ = destination(s, line);
                let _ = target_of(s, line);
                prev_end = s.outer.end;
            }
        }
    }

    /// Random lines over the characters links are made of: the same
    /// guarantees hold, and reading a destination never panics.
    #[test]
    fn link_soup_keeps_the_scanner_guarantees() {
        let alphabet: Vec<char> = "[]()<>!\\\"' ahtps:/.é*_~=`#$".chars().collect();
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        for _ in 0..3000 {
            // A step per line too: a length of 0 would leave the seed, and
            // every line after, as it was.
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let mut line = String::new();
            for _ in 0..(seed % 24) {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                line.push(alphabet[(seed % alphabet.len() as u64) as usize]);
            }
            let len = line.chars().count();
            let mut prev_end = 0;
            for s in scan(&line, &md()) {
                assert!(s.outer.start >= prev_end && s.outer.end > s.outer.start, "{line:?}");
                assert!(s.inner.start >= s.outer.start && s.inner.end <= s.outer.end, "{line:?}");
                assert!(s.outer.end <= len, "{line:?}");
                let _ = (destination(&s, &line), target_of(&s, &line));
                prev_end = s.outer.end;
            }
            // `scan_styled`: a span overlaps another only inside a link's
            // text (no link) or an emphasis outside a link (a link), the
            // spans held there in order; the styled cover stays gap-free.
            let styled = scan_styled(&line, &md());
            // The bodies the next span may lie in, outermost first: each
            // with what it may hold, whether it is in a link, and where the
            // last span held in it ended.
            let mut holders: Vec<(Range<usize>, Keep, bool, usize)> = Vec::new();
            let mut prev_end = 0;
            for s in &styled {
                while holders.last().is_some_and(|h| !h.0.contains(&s.outer.start)) {
                    holders.pop();
                }
                let in_link = match holders.last_mut() {
                    Some((body, keep, in_link, held_end)) => {
                        assert!(s.outer.end <= body.end && keep(s.kind), "{line:?}");
                        assert!(s.outer.start >= *held_end && s.outer.end > s.outer.start, "{line:?}");
                        *held_end = s.outer.end;
                        *in_link
                    }
                    None => {
                        assert!(s.outer.start >= prev_end, "{line:?}");
                        prev_end = s.outer.end;
                        false
                    }
                };
                let keep: Option<Keep> = match s.kind {
                    Inline::Link => Some(|k| !is_link_like(k)),
                    kind if is_prose_wrap(kind) && !in_link => Some(is_link_like),
                    _ => None,
                };
                if let Some(keep) = keep {
                    holders.push((s.inner.clone(), keep, in_link || s.kind == Inline::Link, 0));
                }
            }
            assert!(holders.len() <= 2, "{line:?}");
            let _ = span_at(&line, (seed % 24) as usize, &md());
            let theme = Theme::default();
            let base = StyledSpan { range: 0..len, style: Style::fg(theme.text) };
            let out = styled_line(&line, &styled, &base, &theme);
            let mut at = 0;
            for p in &out {
                assert!(p.range.start == at && p.range.end > p.range.start, "{line:?}");
                at = p.range.end;
            }
            assert_eq!(at, len, "{line:?}");
        }
    }

    #[test]
    fn to_styled_covers_region_without_gaps() {
        let line = "a **b** c";
        let theme = Theme::default();
        let base = StyledSpan {
            range: 0..line.chars().count(),
            style: Style::fg(theme.text),
        };
        let out = styled_line(line, &scan(line, &md()), &base, &theme);
        // Contiguous cover of the whole region.
        assert_eq!(out.first().unwrap().range.start, 0);
        assert_eq!(out.last().unwrap().range.end, line.chars().count());
        for w in out.windows(2) {
            assert_eq!(w[0].range.end, w[1].range.start);
        }
        // The `**` markers are dimmed; the body carries the bold color.
        assert!(out.iter().any(|s| s.style.fg == theme.text_dim && s.style.attrs.dim));
        assert!(out.iter().any(|s| s.style.fg == theme.bold));
    }

    #[test]
    fn never_panics_on_odd_input() {
        for line in [
            "", "*", "**", "***", "~", "==", "`", "[", "](", "![]", "[[", "]]",
            "\\", "#", "# ", "http://", "https://", "*******", "``````", "[a](b",
            "😀 **bold** 🎉", "\t\t- x", "a*b*c*d*e",
            "[a](", "[a](<", "[a](<b", "[a](b \"", "[a](()", "[a](\\", "<", "<h", "<https://",
            "<https://>", "[a](b (c", "![a](<>)", "[a]( )",
            "_", "__", "___", "_ _", "* *", "** **", "a_", "_a", "__a_", "_a__", "~~ ~~",
        ] {
            for s in scan(line, &md()) {
                let _ = (destination(&s, line), target_of(&s, line)); // must not panic
            }
        }
    }
}
