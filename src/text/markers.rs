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

use std::collections::BTreeMap;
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

    pub fn mapped(&self, f: impl Fn(usize) -> usize) -> Self {
        Self::new(f(self.outer.start)..f(self.outer.end), f(self.inner.start)..f(self.inner.end))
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
    /// The first drawn character of each replacement atom.
    pub glyphs: BTreeMap<usize, char>,
}

impl Marks {
    fn hidden(&self, range: Range<usize>, collapse_atoms: bool) -> Vec<bool> {
        let mut hidden = vec![false; range.len()];
        let mut hide = |r: Range<usize>| {
            let start = r.start.max(range.start);
            let end = r.end.min(range.end);
            if start < end {
                hidden[start - range.start..end - range.start].fill(true);
            }
        };
        for s in &self.spans {
            hide(s.open());
            hide(s.close());
        }
        for r in &self.keep {
            hide(r.clone());
        }
        if collapse_atoms {
            for r in &self.atoms {
                hide(r.start + 1..r.end);
            }
        }
        hidden
    }
}

/// What a charwise operator over one line does on a rendered line.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Cut {
    /// The char ranges to delete, sorted and disjoint, adjacent ones joined.
    pub delete: Vec<Range<usize>>,
    /// Expected wrappers after deletion and in the balanced register.
    pub left: Vec<Span>,
    pub taken: Vec<Span>,
    /// The text the register gets: what is deleted (or would be, for a
    /// yank), its markers balanced.
    pub text: String,
}

/// What a charwise operator takes from `range` of a line of `chars` drawn
/// with `marks` concealed. With `change`, the spans whose text the range
/// starts in and wholly covers keep their markers (see [`Cut::left`]).
pub fn cut(chars: &[char], marks: &Marks, range: Range<usize>, change: bool) -> Cut {
    let spans = &marks.spans[..];
    let n = chars.len();
    let range = range.start.min(n)..range.end.min(n);
    let hidden = marks.hidden(0..n, false);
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
    for (k, s) in spans.iter().enumerate() {
        if !gone[k] {
            continue;
        }
        let stays = change && !s.open().is_empty() && !s.close().is_empty()
            && s.inner.start <= range.start && range.start < s.inner.end;
        for i in s.open().chain(s.close()) {
            if i < n {
                take[i] = true;
                del[i] = !stays;
            }
        }
        gone[k] = !stays;
    }
    // Carry the actual wrappers along with both halves. A later scan can
    // then distinguish a damaged delimiter from a literal character.
    let mut taken = Vec::new();
    for s in spans {
        if s.inner.clone().any(|i| take[i]) {
            take[s.open()].fill(true);
            take[s.close()].fill(true);
            taken.push(s.clone());
        }
    }
    let selected: Vec<_> = chars.iter().zip(&take).filter_map(|(&c, &yes)| yes.then_some(c)).collect();
    remap(&mut taken, take);
    let text = if taken.iter().any(|s| space_sensitive(&selected, s) && !s.inner.is_empty()
        && (selected[s.inner.start].is_whitespace() || selected[s.inner.end - 1].is_whitespace()))
    {
        let (text, spans, _) = rebuild(&selected, &taken, 0, false, None);
        taken = spans;
        text
    } else {
        selected.into_iter().collect()
    };
    let mut left: Vec<_> = spans.iter().enumerate()
        .filter(|(k, _)| !gone[*k])
        .map(|(_, s)| s.clone()).collect();
    // A replacement may separate the neighbours again. Wait until Esc
    // before coalescing them, so an unstyled replacement stays unstyled.
    if !change {
        merge_neighbours(chars, &mut left, &mut del);
    }
    remap(&mut left, del.iter().map(|d| !d));
    Cut { delete: runs(&del), left, taken, text }
}

/// Translate every boundary through a filter in one pass.
fn remap(spans: &mut [Span], keep: impl IntoIterator<Item = bool>) {
    let mut map = vec![0];
    for yes in keep {
        map.push(map.last().unwrap() + usize::from(yes));
    }
    for s in spans {
        *s = s.mapped(|i| map[i]);
    }
}

/// Merge compatible spans whose delimiters border the same deletion run.
fn merge_neighbours(chars: &[char], spans: &mut Vec<Span>, del: &mut [bool]) {
    let mut boundaries: BTreeMap<usize, usize> = runs(del).into_iter().map(|r| (r.start, r.end)).collect();
    let openings: BTreeMap<_, _> = spans.iter().enumerate().filter(|(_, s)| !s.open().is_empty())
        .map(|(i, s)| (s.outer.start, i)).collect();
    let mut closing: Vec<_> = (0..spans.len()).filter(|&i| !spans[i].close().is_empty()).collect();
    closing.sort_by_key(|&i| std::cmp::Reverse(spans[i].outer.end));
    for i in closing {
        let close = spans[i].close();
        let Some(&j) = boundaries.get(&close.end).and_then(|at| openings.get(at)) else { continue };
        let open = spans[j].open();
        if chars[close.clone()] == chars[open.clone()] && chars[spans[i].open()] == chars[spans[j].close()] {
            del[close.clone()].fill(true);
            del[open.clone()].fill(true);
            boundaries.remove(&close.end);
            boundaries.insert(close.start, open.end);
            spans[i].inner.end = spans[j].inner.end;
            spans[i].outer.end = spans[j].outer.end;
            spans[j] = Span::new(0..0, 0..0);
        }
    }
    spans.retain(|s| !s.outer.is_empty());
}

fn space_sensitive(chars: &[char], s: &Span) -> bool {
    matches!(chars.get(s.outer.start), Some('*' | '_' | '~' | '=' | '$'))
        && !s.open().is_empty() && !s.close().is_empty()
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
    let hidden = marks.hidden(range.clone(), true);
    range.zip(hidden).filter_map(|(i, hidden)| (!hidden).then_some(i)).collect()
}

/// Normalize register markup against the enclosing destination styles before
/// expanding the count. Matching wrappers inside mixed content are redundant.
pub fn put(chars: &[char], spans: &[Span], at: usize, text: &str, text_spans: &[Span], count: usize) -> (usize, String, Vec<Span>) {
    let source: Vec<char> = text.chars().collect();
    let candidates: Vec<_> = spans.iter()
        .filter(|s| s.outer.start <= at && at <= s.outer.end).collect();
    let mut at = at;
    let mut strip = vec![false; source.len()];
    for s in text_spans {
        if s.open().is_empty() || s.close().is_empty() {
            continue;
        }
        let whole = s.outer == (0..source.len());
        let Some(into) = candidates.iter().rev().find(|dest| {
            let in_body = dest.inner.start <= at && at <= dest.inner.end;
            let at_edge = whole && (at == dest.outer.start || at == dest.outer.end);
            // Padding and width belong to the code fence, not its style.
            let both_code = chars[dest.outer.start] == '`' && source[s.outer.start] == '`';
            (in_body || at_edge) && (both_code
                || (chars[dest.open()] == source[s.open()] && chars[dest.close()] == source[s.close()]))
        }) else { continue };
        at = at.clamp(into.inner.start, into.inner.end);
        strip[s.open()].fill(true);
        strip[s.close()].fill(true);
    }
    let mut range = 0..source.len();
    let mut open = String::new();
    let mut close = String::new();
    if count > 1 {
        // Copies of a whole emphasis span are adjacent. Keep one wrapper
        // around the copies so their delimiters cannot form a new run.
        for s in text_spans {
            if s.outer == range && (strip[s.outer.start] || space_sensitive(&source, s)) {
                if !strip[s.outer.start] {
                    open.extend(&source[s.open()]);
                    close.insert_str(0, &text_of(&source, s.close()));
                }
                range = s.inner.clone();
            }
        }
    }
    let mut own: Vec<_> = text_spans.iter().filter(|s| !strip[s.outer.start]).cloned().collect();
    remap(&mut own, strip.iter().map(|d| !d));
    let body: String = range.filter(|&i| !strip[i]).map(|i| source[i]).collect();
    let start = open.chars().count();
    open.push_str(&body.repeat(count));
    open.push_str(&close);
    if count > 1 {
        let width = body.chars().count();
        let mut repeated = Vec::new();
        for s in own {
            if s.outer.start < start {
                repeated.push(Span::new(s.outer.start..s.outer.end + width * (count - 1),
                    s.inner.start..s.inner.end + width * (count - 1)));
            } else {
                repeated.extend((0..count).map(|k| s.mapped(|i| i + k * width)));
            }
        }
        own = repeated;
    }
    (at, open, own)
}

/// Rebuild a draft whose intended wrappers failed the inline scan. Work in
/// body columns so moving a delimiter never changes which letter the cursor
/// follows. Emit paired delimiters separately for each physical line.
pub fn rebuild(chars: &[char], spans: &[Span], cursor: usize, markdown: bool, parsed: Option<&[Span]>) -> (String, Vec<Span>, usize) {
    let mut hidden = vec![false; chars.len()];
    for s in spans {
        hidden[s.open()].fill(true);
        hidden[s.close()].fill(true);
    }
    let mut body = Vec::new();
    let mut offsets = vec![0];
    for (&c, hide) in chars.iter().zip(hidden) {
        if !hide {
            body.push(c);
        }
        offsets.push(body.len());
    }
    // Markdown cannot represent every nesting. If the nested form
    // failed, close the enclosing style around the inserted spans.
    let mut intervals: Vec<(Range<usize>, &Span)> = Vec::new();
    let mut stack: Vec<(usize, usize)> = Vec::new();
    for s in spans {
        let start = offsets[s.inner.start];
        let end = offsets[s.inner.end];
        if let Some(parsed) = parsed {
            while stack.last().is_some_and(|&(_, stop)| stop <= start) {
                stack.pop();
            }
            let found = parsed.binary_search_by_key(&s.outer.start, |p| p.outer.start)
                .is_ok_and(|i| parsed[i] == *s);
            if let Some((parent, stop)) = stack.last_mut().filter(|_| !found) {
                intervals[*parent].0.end = start;
                let outer = intervals[*parent].1;
                *parent = intervals.len();
                intervals.push((end..*stop, outer));
            }
            stack.push((intervals.len(), end));
        }
        intervals.push((start..end, s));
    }
    let mut wrappers = Vec::new();
    for (interval, s) in intervals {
        let mut start = interval.start;
        let end = interval.end;
        while start < end {
            let stop = (start..end).find(|&i| body[i] == '\n').unwrap_or(end);
            let mut range = start..stop;
            if space_sensitive(chars, s) {
                let Some(lo) = range.clone().find(|&i| !body[i].is_whitespace()) else {
                    start = stop + 1;
                    continue;
                };
                range = lo..range.rfind(|&i| !body[i].is_whitespace()).unwrap() + 1;
            }
            if !range.is_empty() {
                wrappers.push((range, s));
            }
            start = stop + 1;
        }
    }
    wrappers.sort_by_key(|(r, _)| (r.start, std::cmp::Reverse(r.end)));
    // Adjacent copies of the same style need just one fence.
    wrappers.dedup_by(|(r, s), (prev, p)| {
        if prev.end == r.start && chars[p.open()] == chars[s.open()] && chars[p.close()] == chars[s.close()]
            && matches!(chars[p.outer.start], '*' | '_' | '~' | '=' | '`')
        {
            prev.end = r.end;
            true
        } else {
            false
        }
    });
    let mut opens = BTreeMap::<usize, Vec<usize>>::new();
    let mut closes = BTreeMap::<usize, Vec<usize>>::new();
    let mut pairs = Vec::new();
    for (r, s) in wrappers {
        let mut open = text_of(chars, s.open());
        let mut close = text_of(chars, s.close());
        if markdown && open.starts_with('`') {
            let width = open.trim_end().len();
            let content = &body[r.clone()];
            let longest = content.split(|&c| c != '`').map(<[char]>::len).max().unwrap_or(0);
            let fence = "`".repeat(width.max(longest + 1));
            let pad = if content.first() == Some(&'`') || content.last() == Some(&'`') { " " } else { "" };
            open = format!("{fence}{pad}");
            close = format!("{pad}{fence}");
        }
        if markdown && open == "$" && body.get(r.end).is_some_and(char::is_ascii_digit) {
            open = "$$".into();
            close = open.clone();
        }
        if open.starts_with('_') && (r.start.checked_sub(1).is_some_and(|i| body[i].is_alphanumeric())
            || body.get(r.end).is_some_and(|c| c.is_alphanumeric()))
        {
            open = "*".repeat(open.len());
            close = open.clone();
        }
        opens.entry(r.start).or_default().push(pairs.len());
        closes.entry(r.end).or_default().push(pairs.len());
        pairs.push((open, close));
    }
    let mut out = Vec::new();
    let mut expected = vec![Span::new(0..0, 0..0); pairs.len()];
    let mut at = 0;
    for i in 0..=body.len() {
        if let Some(indices) = closes.get(&i) {
            for &j in indices.iter().rev() {
                expected[j].inner.end = out.len();
                out.extend(pairs[j].1.chars());
                expected[j].outer.end = out.len();
            }
        }
        if let Some(indices) = opens.get(&i) {
            for &j in indices {
                expected[j].outer.start = out.len();
                out.extend(pairs[j].0.chars());
                expected[j].inner.start = out.len();
            }
        }
        if i == offsets[cursor.min(chars.len())] {
            at = out.len();
        }
        if let Some(&c) = body.get(i) {
            out.push(c);
        }
    }
    (out.into_iter().collect(), expected, at)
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
        Marks { spans, keep, ..Marks::default() }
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
        assert_eq!(d(line, &marks, 3..8), pair("**ac**", " **_b_** "));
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
        assert_eq!(c.left, vec![Span::new(2..6, 4..4)]);
        // `c$` from `a`: the range starts outside the bold, which goes.
        let c = cut(&chars, &spans, 0..12, true);
        assert_eq!(c.delete, vec![0..12]);
        assert!(c.left.is_empty());
        // Nested: both stay, outermost first.
        let line = "**_x_**";
        let spans = marks(spans_of(line, &[("**", "_x_", "**"), ("_", "x", "_")]), Vec::new());
        let c = cut(&line.chars().collect::<Vec<_>>(), &spans, 3..4, true);
        assert_eq!(c.delete, vec![3..4]);
        assert_eq!(c.left, vec![Span::new(0..6, 2..4), Span::new(2..4, 3..3)]);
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
        let m = Marks { spans: spans_of(line, &[("$", r"\alpha", "$")]), atoms: std::iter::once(3..9).collect(), ..Marks::default() };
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
        let (at, text, _) = put(&chars, &spans_of(line, marks), at, text, &spans_of(text, tmarks), 1);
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
        // Matching wrappers can be absorbed from mixed register content.
        assert_eq!(p("**bold**", &bold, 4, "**x** y", &x), "**box yld**");
        // Nested: bold italic into bold keeps the italic.
        assert_eq!(p("**bold**", &bold, 4, "**_x_**", &[("**", "_x_", "**"), ("_", "x", "_")]), "**bo_x_ld**");
    }
}
