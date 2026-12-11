//! Markers follow the text: what a charwise operator takes on a line drawn
//! rendered, where the `**`, `` ` ``, `[`…`](url)` around the text are hidden.
//!
//! The operator's range is in source columns, but it acts on what is seen:
//!
//! - It deletes the VISIBLE characters in the range. A hidden marker in the
//!   range stays when its span keeps some text: `x` in a bold word leaves
//!   the word bold.
//! - A span whose visible text all goes takes its markers with it: `x` on a
//!   bold word's only letter removes the `**` too, and deleting all of a
//!   link's text removes the whole link, URL and all.
//! - Two spans with the same markers that the deletion brings together
//!   become one (`**a** x **b**` less ` x ` is `**ab**`), so no `****`
//!   is left between them.
//! - What the register gets is the deleted text with its markers
//!   balanced: a span taken whole keeps its own markers, and a span taken
//!   in part has its markers put around the part (`yl` on the `o` of
//!   `**bold**` yanks `**o**`), so a put shows it as it was shown.
//! - Line structure (a heading's `## `, a list marker, a quote bar: the
//!   [`Marks::keep`] ranges) is never deleted on a single line.
//! - Text drawn as something else (inline math, `$\alpha$` drawn `α`: the
//!   [`Marks::atoms`]) goes whole or not at all.
//!
//! Text layer: the spans come in as plain char ranges, so this knows
//! nothing of how they were found.

use std::ops::Range;

/// One inline construct: `outer` with its markers, `inner` its text.
/// `outer.start..inner.start` is the opening marker and
/// `inner.end..outer.end` the closing one, either possibly empty. Spans
/// either nest or are disjoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    pub outer: Range<usize>,
    pub inner: Range<usize>,
}

impl Span {
    pub fn new(outer: Range<usize>, inner: Range<usize>) -> Self {
        Span { outer, inner }
    }

    fn open(&self) -> Range<usize> {
        self.outer.start..self.inner.start
    }

    fn close(&self) -> Range<usize> {
        self.inner.end..self.outer.end
    }
}

/// What a line drawn rendered hides, for [`cut`] and [`visible`].
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Marks {
    /// The inline spans, their markers hidden.
    pub spans: Vec<Span>,
    /// Other hidden ranges: the line's structure, which a charwise
    /// operator on one line never deletes.
    pub keep: Vec<Range<usize>>,
    /// Ranges of text drawn as something else, seen as one character at
    /// their start: taken whole when any of it is.
    pub atoms: Vec<Range<usize>>,
}

impl Marks {
    /// Whether column `i` is hidden: a span's marker or structure.
    fn hidden(&self, i: usize) -> bool {
        self.spans.iter().any(|s| s.open().contains(&i) || s.close().contains(&i)) || self.keep.iter().any(|r| r.contains(&i))
    }

    /// Whether column `i` is inside an atom but not at its start.
    fn in_atom(&self, i: usize) -> bool {
        self.atoms.iter().any(|r| r.start < i && i < r.end)
    }
}

/// What a charwise operator over one line does on a rendered line.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Cut {
    /// The char ranges to delete, sorted and disjoint, adjacent ones joined.
    pub delete: Vec<Range<usize>>,
    /// The text the register gets: what is deleted (or would be, for a
    /// yank), its markers balanced.
    pub text: String,
    /// For a change: the spans whose whole text was replaced but whose
    /// markers stay, so what is typed takes their style (`cw` on a bold
    /// word types bold). Their markers, in deleted-line coordinates: the
    /// opening one ends and the closing one starts where typing goes.
    pub kept: Vec<(String, String)>,
}

/// What a charwise operator takes from `range` of a line of `chars` drawn
/// with `marks` concealed. With `change`, the spans whose text the range
/// starts in and wholly covers keep their markers (see [`Cut::kept`]).
pub fn cut(chars: &[char], marks: &Marks, range: Range<usize>, change: bool) -> Cut {
    let spans = &marks.spans[..];
    let n = chars.len();
    let range = range.start.min(n)..range.end.min(n);
    let hidden: Vec<bool> = (0..n).map(|i| marks.hidden(i)).collect();
    // What the register takes and what goes from the line: the visible
    // characters in the range, then the markers of the spans they empty.
    let mut take: Vec<bool> = (0..n).map(|i| range.contains(&i) && !hidden[i]).collect();
    // An atom any of which is taken is taken whole.
    for r in &marks.atoms {
        let r = r.start.min(n)..r.end.min(n);
        if r.clone().any(|i| take[i]) {
            for i in r {
                take[i] = !hidden[i];
            }
        }
    }
    let mut gone = vec![false; spans.len()];
    for (k, s) in spans.iter().enumerate() {
        let mut visible = s.inner.clone().filter(|&i| i < n && !hidden[i]).peekable();
        gone[k] = if visible.peek().is_none() {
            // A span with no text to see: gone when the range takes it whole.
            !s.outer.is_empty() && range.start <= s.outer.start && s.outer.end <= range.end
        } else {
            visible.all(|i| take[i])
        };
    }
    let mut del = take.clone();
    let mut kept = Vec::new();
    // The kept spans, outermost first: the scanner lists an outer span first.
    let mut keeping: Vec<usize> = Vec::new();
    for (k, s) in spans.iter().enumerate() {
        if !gone[k] {
            continue;
        }
        let stays = change && s.inner.start <= range.start && range.start <= s.inner.end;
        for i in s.open().chain(s.close()) {
            if i < n {
                take[i] = true;
                del[i] = !stays;
            }
        }
        if stays {
            keeping.push(k);
        }
    }
    keeping.sort_by_key(|&k| (spans[k].outer.start, std::cmp::Reverse(spans[k].outer.end)));
    for &k in &keeping {
        let s = &spans[k];
        kept.push((text_of(chars, s.open()), text_of(chars, s.close())));
    }
    merge_neighbours(chars, spans, &gone, &mut del);
    Cut {
        delete: runs(&del),
        text: balanced_text(chars, spans, &gone, &take, &hidden),
        kept,
    }
}

/// Two spans the deletion brings together, the first's closing marker
/// then the second's opening one with nothing left between them, become
/// one when the markers are the same: both markers go.
fn merge_neighbours(chars: &[char], spans: &[Span], gone: &[bool], del: &mut [bool]) {
    let n = chars.len();
    let live: Vec<&Span> = spans.iter().zip(gone).filter(|(_, g)| !**g).map(|(s, _)| s).collect();
    loop {
        let mut merged = false;
        for a in &live {
            for b in &live {
                let (close, open) = (a.close(), b.open());
                if close.is_empty() || open.is_empty() || close.end > open.start || open.end > n {
                    continue;
                }
                let kept = |r: &Range<usize>| r.clone().all(|i| !del[i]);
                let between = (close.end..open.start).all(|i| del[i]);
                // Something between them must have gone: two spans the
                // scanner found side by side are left as they are.
                let something = close.end < open.start;
                if something && between && kept(&close) && kept(&open) && chars[close.clone()] == chars[open.clone()] {
                    for i in close.chain(open) {
                        del[i] = true;
                    }
                    merged = true;
                }
            }
        }
        if !merged {
            break;
        }
    }
}

/// The taken characters in order, with the markers of each span taken
/// only in part put around its part.
fn balanced_text(chars: &[char], spans: &[Span], gone: &[bool], take: &[bool], hidden: &[bool]) -> String {
    let n = chars.len();
    let Some(lo) = (0..n).find(|&i| take[i]) else { return String::new() };
    let hi = (0..n).rposition(|i| take[i]).map_or(lo, |i| i + 1);
    // Each span cut in part: where its taken part starts and ends.
    let mut parts: Vec<(usize, usize, &Span)> = Vec::new();
    for (k, s) in spans.iter().enumerate() {
        if gone[k] {
            continue;
        }
        let inner = s.inner.start.min(n)..s.inner.end.min(n);
        if !inner.clone().any(|i| take[i] && !hidden[i]) {
            continue;
        }
        let first = inner.clone().find(|&i| take[i]).unwrap_or(inner.start);
        let last = inner.clone().rev().find(|&i| take[i]).unwrap_or(first);
        parts.push((first, last, s));
    }
    // Opened outermost first, closed innermost first.
    parts.sort_by_key(|(_, _, s)| (s.outer.start, std::cmp::Reverse(s.outer.end)));
    let mut out = String::new();
    for i in lo..hi {
        for (first, _, s) in &parts {
            if *first == i {
                out.extend(&chars[s.open()]);
            }
        }
        if take[i] {
            out.push(chars[i]);
        }
        for (_, last, s) in parts.iter().rev() {
            if *last == i {
                out.extend(&chars[s.close()]);
            }
        }
    }
    out
}

fn text_of(chars: &[char], r: Range<usize>) -> String {
    chars[r.start.min(chars.len())..r.end.min(chars.len())].iter().collect()
}

/// The runs of `true` in `flags`, as ranges.
fn runs(flags: &[bool]) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = Vec::new();
    for (i, &f) in flags.iter().enumerate() {
        if !f {
            continue;
        }
        match out.last_mut() {
            Some(r) if r.end == i => r.end = i + 1,
            _ => out.push(i..i + 1),
        }
    }
    out
}

/// The columns of the line in `range` that are seen, in order: those not
/// hidden, an atom counted once, at its start. What `x` and `X` count.
pub fn visible(marks: &Marks, range: Range<usize>) -> Vec<usize> {
    range.filter(|&i| !marks.hidden(i) && !marks.in_atom(i)).collect()
}

/// Where a put of `text` (its own spans `text_spans`) goes into a line of
/// `chars` drawn with `spans`, at column `at`, and what it puts: text
/// whose whole is a span with the same markers as one it goes into, or
/// lands right against, loses those markers, so `p` of `**x**` inside a
/// bold word adds a bold `x` rather than ending the bold word there.
pub fn put(chars: &[char], spans: &[Span], at: usize, text: &str, text_spans: &[Span]) -> (usize, String) {
    let mut at = at;
    let mut text: Vec<char> = text.chars().collect();
    let mut text_spans: Vec<Span> = text_spans.to_vec();
    while let Some(top) = text_spans.iter().find(|s| s.outer == (0..text.len())).cloned() {
        let (open, close) = (&text[top.open()], &text[top.close()]);
        if open.is_empty() && close.is_empty() {
            break;
        }
        let same = |s: &&Span| {
            s.close().end <= chars.len() && &chars[s.open()] == open && &chars[s.close()] == close
        };
        // Into the span's text, or against its outside: then into its text.
        let Some(into) = spans
            .iter()
            .filter(same)
            .filter(|s| s.outer.start <= at && at <= s.outer.end)
            .max_by_key(|s| s.outer.start)
        else {
            break;
        };
        at = at.clamp(into.inner.start, into.inner.end);
        let shift = top.inner.start;
        text = text[top.inner.clone()].to_vec();
        text_spans = text_spans
            .into_iter()
            .filter(|s| s.outer != top.outer && top.inner.start <= s.outer.start && s.outer.end <= top.inner.end)
            .map(|s| Span::new(s.outer.start - shift..s.outer.end - shift, s.inner.start - shift..s.inner.end - shift))
            .collect();
    }
    (at, text.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The spans of `line`, each given as (opening marker, text, closing
    /// marker) and found left to right, each one searched for from just
    /// inside the last one's opening marker, so a nested span follows the
    /// span holding it.
    fn spans_of(line: &str, marks: &[(&str, &str, &str)]) -> Vec<Span> {
        let chars: Vec<char> = line.chars().collect();
        let mut out = Vec::new();
        let mut from = 0;
        for (open, text, close) in marks {
            let whole: Vec<char> = format!("{open}{text}{close}").chars().collect();
            let at = (from..=chars.len() - whole.len())
                .find(|&i| chars[i..i + whole.len()] == whole[..])
                .unwrap_or_else(|| panic!("{open}{text}{close} not in {line}"));
            let o = open.chars().count();
            let t = text.chars().count();
            out.push(Span::new(at..at + whole.len(), at + o..at + o + t));
            from = at + o;
        }
        out
    }

    /// `cut` over `line`, then the line left and the register text.
    fn marks(spans: Vec<Span>, keep: Vec<Range<usize>>) -> Marks {
        Marks { spans, keep, atoms: Vec::new() }
    }

    fn run(line: &str, spans: &[Span], keep: &[Range<usize>], range: Range<usize>, change: bool) -> (String, String) {
        let chars: Vec<char> = line.chars().collect();
        let c = cut(&chars, &marks(spans.to_vec(), keep.to_vec()), range, change);
        let mut left = String::new();
        for (i, ch) in chars.iter().enumerate() {
            if !c.delete.iter().any(|r| r.contains(&i)) {
                left.push(*ch);
            }
        }
        (left, c.text)
    }

    fn d(line: &str, marks: &[(&str, &str, &str)], range: Range<usize>) -> (String, String) {
        run(line, &spans_of(line, marks), &[], range, false)
    }

    fn pair(a: &str, b: &str) -> (String, String) {
        (a.to_string(), b.to_string())
    }

    #[test]
    fn a_letter_inside_a_span_goes_and_the_span_stays() {
        // `x` on the `o` of each inline kind.
        for (open, close) in [("**", "**"), ("_", "_"), ("*", "*"), ("***", "***"), ("~~", "~~"), ("==", "=="), ("`", "`"), ("$", "$"), ("[", "](http://u)"), ("[[", "]]"), ("<", ">")] {
            let line = format!("a {open}bold{close} c");
            let o = 2 + open.chars().count();
            let got = d(&line, &[(open, "bold", close)], o + 1..o + 2);
            assert_eq!(got, pair(&format!("a {open}bld{close} c"), &format!("{open}o{close}")), "{open}");
        }
    }

    #[test]
    fn the_only_letter_takes_its_markers_with_it() {
        for (open, close) in [("**", "**"), ("_", "_"), ("~~", "~~"), ("==", "=="), ("`", "`"), ("[", "](u)"), ("[[", "]]")] {
            let line = format!("a {open}b{close} c");
            let o = 2 + open.chars().count();
            let got = d(&line, &[(open, "b", close)], o..o + 1);
            assert_eq!(got, pair("a  c", &format!("{open}b{close}")), "{open}");
        }
    }

    #[test]
    fn a_word_taken_whole_keeps_its_markers_in_the_register() {
        // `dw` on `bold`: from the `b` to the `n` of `next`.
        let line = "**bold** next";
        let got = d(line, &[("**", "bold", "**")], 2..9);
        assert_eq!(got, pair("next", "**bold** "));
        // `yw` takes the same text and leaves the line.
        let chars: Vec<char> = line.chars().collect();
        let c = cut(&chars, &marks(spans_of(line, &[("**", "bold", "**")]), Vec::new()), 2..9, false);
        assert_eq!(c.text, "**bold** ");
    }

    #[test]
    fn deleting_up_to_a_span_leaves_its_opening_marker() {
        // `dw` on `a` of `a **bc** d`: the range runs over the hidden `**`.
        let got = d("a **bc** d", &[("**", "bc", "**")], 0..4);
        assert_eq!(got, pair("**bc** d", "a "));
    }

    #[test]
    fn part_of_a_span_and_text_before_it() {
        // `x**bc**`, the range over `x`, `**` and `b`.
        let got = d("x**bc**", &[("**", "bc", "**")], 0..4);
        assert_eq!(got, pair("**c**", "x**b**"));
    }

    #[test]
    fn the_end_of_a_span_and_text_after_it() {
        let got = d("**ab** cd", &[("**", "ab", "**")], 3..8);
        assert_eq!(got, pair("**a**d", "**b** c"));
    }

    #[test]
    fn several_spans_and_the_text_between() {
        let line = "a **b** _c_ `d` e";
        let marks = [("**", "b", "**"), ("_", "c", "_"), ("`", "d", "`")];
        let got = d(line, &marks, 0..line.chars().count());
        assert_eq!(got, pair("", line));
        // From inside the first to inside the last: both ends cut, the middle whole.
        let line = "**ab** _c_ `de`";
        let marks = [("**", "ab", "**"), ("_", "c", "_"), ("`", "de", "`")];
        let got = d(line, &marks, 3..13);
        assert_eq!(got, pair("**a**`e`", "**b** _c_ `d`"));
    }

    #[test]
    fn nested_spans() {
        // `**_x_**`: bold holding italic.
        let line = "**_x_**";
        let marks = [("**", "_x_", "**"), ("_", "x", "_")];
        assert_eq!(d(line, &marks, 3..4), pair("", "**_x_**"));
        // `**_xy_**` less `x`: both stay.
        let line = "**_xy_**";
        let marks = [("**", "_xy_", "**"), ("_", "xy", "_")];
        assert_eq!(d(line, &marks, 3..4), pair("**_y_**", "**_x_**"));
        // `**a _b_ c**` less ` b `: the italic goes whole inside the cut bold.
        let line = "**a _b_ c**";
        let marks = [("**", "a _b_ c", "**"), ("_", "b", "_")];
        assert_eq!(d(line, &marks, 3..8), pair("**ac**", "** _b_ **"));
        // A link in bold, all of the link's text deleted.
        let line = "**see [docs](u) now**";
        let marks = [("**", "see [docs](u) now", "**"), ("[", "docs", "](u)")];
        assert_eq!(d(line, &marks, 7..11), pair("**see  now**", "**[docs](u)**"));
    }

    #[test]
    fn adjacent_spans() {
        // `**a**_b_`: deleting `a` leaves `_b_`, deleting `b` leaves `**a**`.
        let line = "**a**_b_";
        let marks = [("**", "a", "**"), ("_", "b", "_")];
        assert_eq!(d(line, &marks, 2..3), pair("_b_", "**a**"));
        assert_eq!(d(line, &marks, 6..7), pair("**a**", "_b_"));
        // Side by side as found, they are not merged by an unrelated cut.
        let line = "**a**__b__ c";
        let marks = [("**", "a", "**"), ("__", "b", "__")];
        assert_eq!(d(line, &marks, 11..12), pair("**a**__b__ ", "c"));
    }

    #[test]
    fn spans_brought_together_with_the_same_markers_become_one() {
        let line = "**a** x **b**";
        let marks = [("**", "a", "**"), ("**", "b", "**")];
        assert_eq!(d(line, &marks, 5..8), pair("**ab**", " x "));
        // Different markers stay two.
        let line = "**a** x _b_";
        let marks = [("**", "a", "**"), ("_", "b", "_")];
        assert_eq!(d(line, &marks, 5..8), pair("**a**_b_", " x "));
        // Nested pairs merge at every level.
        let line = "**_a_** x **_b_**";
        let marks = [("**", "_a_", "**"), ("_", "a", "_"), ("**", "_b_", "**"), ("_", "b", "_")];
        assert_eq!(d(line, &marks, 7..10), pair("**_ab_**", " x "));
        // Links never merge: `](u)` is not `[`.
        let line = "[a](u) x [b](v)";
        let marks = [("[", "a", "](u)"), ("[", "b", "](v)")];
        assert_eq!(d(line, &marks, 6..9), pair("[a](u)[b](v)", " x "));
    }

    #[test]
    fn escaped_markers() {
        // `\*` is a span whose opening marker is the backslash.
        let line = r"a \*b";
        let marks = [("\\", "*", "")];
        // `x` on the `*`: the backslash goes with it.
        assert_eq!(d(line, &marks, 3..4), pair("a b", r"\*"));
        // `x` on `b` leaves the escape.
        assert_eq!(d(line, &marks, 4..5), pair(r"a \*", "b"));
        // `d0` from `b`: the escape is taken whole.
        assert_eq!(d(line, &marks, 0..4), pair("b", r"a \*"));
    }

    #[test]
    fn links() {
        let line = "see [the docs](http://x.y) now";
        let marks = [("[", "the docs", "](http://x.y)")];
        // Deleting all of the text removes the whole link.
        assert_eq!(d(line, &marks, 5..13), pair("see  now", "[the docs](http://x.y)"));
        // Part of it keeps the link, URL and all.
        assert_eq!(d(line, &marks, 5..9), pair("see [docs](http://x.y) now", "[the ](http://x.y)"));
        // `dw` on `see`: up to the `t` of `the`, over the hidden `[`.
        assert_eq!(d(line, &marks, 0..5), pair("[the docs](http://x.y) now", "see "));
        // `d$` from `docs`: the URL stays with what is left.
        assert_eq!(d(line, &marks, 9..30), pair("see [the ](http://x.y)", "[docs](http://x.y) now"));
    }

    #[test]
    fn line_structure_is_kept() {
        // `d0` from `i` of a rendered heading keeps it a heading.
        let line = "## Heading";
        assert_eq!(run(line, &[], std::slice::from_ref(&(0..3)), 0..7, false), pair("## ing", "Head"));
        // and of a list item holding bold.
        let line = "- **ab** c";
        let marks = [("**", "ab", "**")];
        assert_eq!(run(line, &spans_of(line, &marks), std::slice::from_ref(&(0..2)), 0..5, false), pair("- **b** c", "**a**"));
    }

    #[test]
    fn a_change_keeps_the_markers_of_what_it_replaces() {
        // `cw` on `bold`: the markers stay, typing goes between them.
        let line = "a **bold** c";
        let chars: Vec<char> = line.chars().collect();
        let spans = marks(spans_of(line, &[("**", "bold", "**")]), Vec::new());
        let c = cut(&chars, &spans, 4..8, true);
        assert_eq!(c.delete, vec![4..8]);
        assert_eq!(c.text, "**bold**");
        assert_eq!(c.kept, vec![pair("**", "**")]);
        // `c$` from `a`: the range starts outside the bold, which goes.
        let c = cut(&chars, &spans, 0..12, true);
        assert_eq!(c.delete, vec![0..12]);
        assert!(c.kept.is_empty());
        // Nested: both stay, outermost first.
        let line = "**_x_**";
        let spans = marks(spans_of(line, &[("**", "_x_", "**"), ("_", "x", "_")]), Vec::new());
        let c = cut(&line.chars().collect::<Vec<_>>(), &spans, 3..4, true);
        assert_eq!(c.delete, vec![3..4]);
        assert_eq!(c.kept, vec![pair("**", "**"), pair("_", "_")]);
        // A delete over the same range takes the markers.
        let c = cut(&line.chars().collect::<Vec<_>>(), &spans, 3..4, false);
        assert_eq!(c.delete, vec![0..7]);
    }

    #[test]
    fn empty_and_out_of_range() {
        let line = "**a**";
        let marks = [("**", "a", "**")];
        assert_eq!(d(line, &marks, 2..2), pair(line, ""));
        assert_eq!(d(line, &marks, 3..99), pair(line, ""));
        assert_eq!(d("", &[], 0..5), pair("", ""));
        // A range over markers only takes nothing.
        assert_eq!(d(line, &marks, 0..2), pair(line, ""));
    }

    #[test]
    fn visible_columns_skip_markers_and_structure() {
        let line = "- **ab** [c](u)";
        let spans = spans_of(line, &[("**", "ab", "**"), ("[", "c", "](u)")]);
        assert_eq!(visible(&marks(spans, std::iter::once(0..2).collect()), 0..15), vec![4, 5, 8, 10]);
    }

    #[test]
    fn drawn_math_goes_whole() {
        // `$\alpha$ b`, its text drawn `α`: one character seen.
        let line = r"a $\alpha$ b";
        let m = Marks { spans: spans_of(line, &[("$", r"\alpha", "$")]), keep: Vec::new(), atoms: std::iter::once(3..9).collect() };
        assert_eq!(visible(&m, 0..12), vec![0, 1, 3, 10, 11]);
        let chars: Vec<char> = line.chars().collect();
        let c = cut(&chars, &m, 3..4, false);
        assert_eq!(c.delete, vec![2..10]);
        assert_eq!(c.text, r"$\alpha$");
        // `dw` from `a`, over the `$`: the math stays.
        let c = cut(&chars, &m, 0..3, false);
        assert_eq!(c.delete, vec![0..2]);
    }

    fn p(line: &str, marks: &[(&str, &str, &str)], at: usize, text: &str, tmarks: &[(&str, &str, &str)]) -> String {
        let chars: Vec<char> = line.chars().collect();
        let (at, text) = put(&chars, &spans_of(line, marks), at, text, &spans_of(text, tmarks));
        let mut out: String = chars[..at].iter().collect();
        out.push_str(&text);
        out.extend(&chars[at..]);
        out
    }

    #[test]
    fn a_put_into_the_same_style_drops_its_markers() {
        let bold = [("**", "bold", "**")];
        let x = [("**", "x", "**")];
        // `p` after the `o` of a bold word.
        assert_eq!(p("**bold**", &bold, 4, "**x**", &x), "**boxld**");
        // After its last letter, and `P` against its outside.
        assert_eq!(p("**bold** a", &bold, 6, "**x**", &x), "**boldx** a");
        assert_eq!(p("**bold** a", &bold, 8, "**x**", &x), "**boldx** a");
        assert_eq!(p("a **bold**", &bold, 2, "**x**", &x), "a **xbold**");
        // Elsewhere, and into another style, it stays as it is.
        assert_eq!(p("**bold** a", &bold, 9, "**x**", &x), "**bold** **x**a");
        assert_eq!(p("_it_", &[("_", "it", "_")], 2, "**x**", &x), "_i**x**t_");
        // Text that is only partly the span is put as it is.
        assert_eq!(p("**bold**", &bold, 4, "**x** y", &x), "**bo**x** yld**");
        // Nested: bold italic into bold keeps the italic.
        assert_eq!(p("**bold**", &bold, 4, "**_x_**", &[("**", "_x_", "**"), ("_", "x", "_")]), "**bo_x_ld**");
    }
}
