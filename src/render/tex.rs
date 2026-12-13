//! TeX highlighting, for `.tex` buffers ([`Syntax::Tex`]).
//!
//! Built without a dependency, like fenced code ([`super::markdown::code`]):
//! a per-line scanner that knows the handful of things a TeX reader wants to
//! tell apart, not a TeX parser. It has no notion of catcodes, macros or
//! packages.
//!
//! | Token | Style |
//! | --- | --- |
//! | `\name`, `\@name`, a control symbol (`\\`, `\%`, `\,`) | `syntax_keyword` |
//! | the name in `\begin{name}` / `\end{name}` | `syntax_function` |
//! | `{` `}` `[` `]` `&` `~` | `syntax_punct` |
//! | `%` to the end of the line, not `\%` | `syntax_comment` |
//! | math: `$…$`, `$$…$$`, `\(…\)`, `\[…\]`, math environments | `code` |
//! | verbatim: `verbatim`, `verbatim*`, `lstlisting`, `minted`, `comment` environments, `\verb\|…\|` | `code` on `code_bg` |
//! | the brace argument of `\section` and its kin | bold, on top of the above |
//!
//! What crosses a line is [`TexCont`]: an open display math region, math
//! environment or verbatim environment. It rides in the block cache's carry
//! ([`Open::Tex`]), as a fence's lexer state does, so the incremental rescan
//! there stops as soon as the state leaving a line is what it was. Inline
//! math (`$…$`, `\(…\)`) and a sectioning argument end at the end of their
//! line, open or not: a stray `$` styles one line, not the rest of the file.
//! An unclosed display region or environment runs to the end of the file, as
//! an unclosed fence does.
//!
//! Checked against Neovim 0.11.5's `syntax/tex.vim`: `\%` is not a comment, a
//! `%` inside `\verb|…|` or `verbatim` is not one either, a `%` inside math is,
//! and `\begin{verbatim}` makes the rest of its own line verbatim.
//!
//! [`Syntax::Tex`]: crate::text::buffer::Syntax::Tex
//! [`Open::Tex`]: super::markdown::block::Open::Tex

use std::ops::Range;

use super::markdown::inline::{Inline, InlineSpan};
use super::theme::{Attrs, Color, Style, Theme};
use super::StyledSpan;

/// Math environments: their body, and the `\begin`/`\end` lines around it,
/// are math.
const MATH_ENVS: &[&str] = &[
    "equation", "equation*", "align", "align*", "gather", "gather*", "multline", "multline*", "flalign",
    "flalign*", "alignat", "alignat*", "eqnarray", "eqnarray*", "math", "displaymath",
];

/// Environments whose body is taken as it is: no commands, comments or math.
const VERBATIM_ENVS: &[&str] = &["verbatim", "verbatim*", "lstlisting", "minted", "comment"];

/// Whether a verbatim environment's body starts on the line after its opener
/// (`\begin{minted}{python}`, `\begin{lstlisting}[language=C]`: the rest of
/// the opener line is its arguments), rather than right after `\begin{…}`.
fn body_starts_next_line(env: u8) -> bool {
    matches!(VERBATIM_ENVS[usize::from(env)], "lstlisting" | "minted")
}

/// Commands whose brace argument is a heading: it is drawn bold.
const SECTIONING: &[&str] = &[
    "part", "chapter", "section", "subsection", "subsubsection", "paragraph", "subparagraph", "title",
];

/// The scanner state entering a line. Small and `Copy` on purpose, as
/// [`super::markdown::code::Cont`] is: it is stored per line in the block
/// cache's carry and compared on every incremental rescan.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TexCont {
    /// Body text.
    #[default]
    None,
    /// Inside `$$…$$`.
    DisplayDollars,
    /// Inside `\[…\]`.
    DisplayBracket,
    /// Inside a math environment, `MATH_ENVS[i]`, closed by its own `\end`.
    MathEnv(u8),
    /// Inside a verbatim environment, `VERBATIM_ENVS[i]`, closed by its own
    /// `\end` only.
    Verbatim(u8),
}

impl TexCont {
    /// The math environment this state is inside, by name: `"align*"` for
    /// [`TexCont::MathEnv`] of `align*`. `None` for any other state.
    pub fn math_env(self) -> Option<&'static str> {
        match self {
            TexCont::MathEnv(k) => MATH_ENVS.get(usize::from(k)).copied(),
            _ => None,
        }
    }
}

/// What a run of characters is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// `\name` or a control symbol.
    Command,
    /// The name in `\begin{…}` / `\end{…}`.
    EnvName,
    /// `{` `}` `[` `]` `&` `~`.
    Punct,
    Comment,
    /// A math region, delimiters included.
    Math,
    /// A verbatim body, or a whole `\verb|…|`.
    Verbatim,
}

/// One classified run, in CHAR indices, as [`StyledSpan`] counts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    pub range: Range<usize>,
    pub class: Class,
}

/// What a scan found on one line: the tokens, in order and not overlapping
/// (plain text is the gaps between them), and the sectioning arguments to
/// draw bold. Both in char indices.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Scanned {
    pub tokens: Vec<Token>,
    pub bold: Vec<Range<usize>>,
}

/// The state leaving `line`, entered in `cont`. What the block classifier
/// calls for every line; it keeps no tokens.
pub fn next_cont(line: &str, cont: TexCont) -> TexCont {
    // Body text with no `\` or `$` cannot open anything: the common prose
    // line costs one pass over its bytes.
    if cont == TexCont::None && !line.bytes().any(|b| b == b'\\' || b == b'$') {
        return TexCont::None;
    }
    Scanner::new(line, None).run(cont)
}

/// Scan `line` entered in `cont`: its tokens, and the state leaving it.
pub fn scan(line: &str, cont: TexCont) -> (Scanned, TexCont) {
    let mut out = Scanned::default();
    let next = Scanner::new(line, Some(&mut out)).run(cont);
    to_chars(line, &mut out);
    (out, next)
}

/// Control words in source order, including inside math, in byte offsets.
/// Used by `gf` so comments and verbatim follow the highlighting rules.
pub fn commands(line: &str, entering: TexCont) -> Vec<Range<usize>> {
    let mut commands = Vec::new();
    let mut scanner = Scanner::new(line, None);
    scanner.commands = Some(&mut commands);
    scanner.run(entering);
    commands
}

/// The math spans of one TeX line, for concealment: each `$…$`, `\(…\)`,
/// and a display opener in the middle of a line (`see \[x\] here`,
/// `a $$x$$ b`), as [`Inline::Latex`] spans. The outer range includes the
/// delimiters and the inner range covers the TeX between them, in char indices.
/// A line starting with a display opener after spaces or tabs yields no spans.
/// A line entering inside a math or verbatim region also yields no spans,
/// even if that line closes the region.
pub fn math_spans(line: &str, entering: TexCont) -> Vec<InlineSpan> {
    let mut spans = Vec::new();
    if entering != TexCont::None || !line.bytes().any(|b| matches!(b, b'\\' | b'$')) {
        return spans;
    }

    let mut scanner = Scanner::new(line, None);
    scanner.spans = Some(&mut spans);
    scanner.run(entering);

    if !line.is_ascii() {
        let mut map = CharOf::new(line);
        for span in &mut spans {
            let start = map.at(span.outer.start);
            span.inner = map.at(span.inner.start)..map.at(span.inner.end);
            span.outer = start..map.at(span.outer.end);
        }
    }
    spans
}

/// The spans for one line of a TeX buffer entered in `cont`, covering all of
/// it (`len` characters), as [`crate::render::markdown::style_line_with`]
/// returns.
pub fn style_line(line: &str, cont: TexCont, theme: &Theme) -> Vec<StyledSpan> {
    let len = line.chars().count();
    if len == 0 {
        return Vec::new();
    }
    let base = Style { fg: theme.text, bg: Color::None, attrs: Attrs::default() };
    let (scanned, _) = scan(line, cont);
    let mut out: Vec<StyledSpan> = Vec::with_capacity(scanned.tokens.len() * 2 + 1);
    let mut at = 0;
    for token in scanned.tokens {
        if token.range.start > at {
            out.push(StyledSpan { range: at..token.range.start, style: base });
        }
        let style = match token.class {
            Class::Command => Style::fg(theme.syntax_keyword),
            Class::EnvName => Style::fg(theme.syntax_function),
            Class::Punct => Style::fg(theme.syntax_punct),
            Class::Comment => Style::fg(theme.syntax_comment),
            Class::Math => Style::fg(theme.code),
            Class::Verbatim => Style { fg: theme.code, bg: theme.code_bg, attrs: Attrs::default() },
        };
        at = token.range.end;
        out.push(StyledSpan { range: token.range, style });
    }
    if at < len {
        out.push(StyledSpan { range: at..len, style: base });
    }
    // A bold range starts and ends on token edges (after the `{`, before the
    // `}`, a comment or the end of the line), so each span is wholly inside
    // one or wholly outside.
    if !scanned.bold.is_empty() {
        for span in &mut out {
            if scanned.bold.iter().any(|b| b.start <= span.range.start && span.range.end <= b.end) {
                span.style.attrs.bold = theme.bold_attr;
            }
        }
    }
    out
}

/// How a math region ends.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Closer {
    /// `$`, and it ends with the line too.
    Dollar,
    /// `\)`, and it ends with the line too.
    Paren,
    Dollars,
    Bracket,
    Env(u8),
}

impl Closer {
    fn of(cont: TexCont) -> Option<Closer> {
        match cont {
            TexCont::DisplayDollars => Some(Closer::Dollars),
            TexCont::DisplayBracket => Some(Closer::Bracket),
            TexCont::MathEnv(k) => Some(Closer::Env(k)),
            TexCont::None | TexCont::Verbatim(_) => None,
        }
    }
}

/// The brace argument of `\begin`/`\end` ending at `i`: `{name}`, no
/// nesting, after any spaces or tabs (TeX skips them after a control
/// word, so `\end {x}` is `\end{x}`). The name's range and the offset
/// past the `}`.
pub(super) fn env_arg(b: &[u8], mut i: usize) -> Option<(Range<usize>, usize)> {
    while matches!(b.get(i), Some(b' ' | b'\t')) {
        i += 1;
    }
    if b.get(i) != Some(&b'{') {
        return None;
    }
    let rest = &b[i + 1..];
    let close = rest.iter().position(|&c| c == b'}' || c == b'{' || c == b'\\' || c == b'%')?;
    (rest[close] == b'}').then(|| (i + 1..i + 1 + close, i + close + 2))
}

/// One pass over one line, in BYTE offsets (every character it looks for is
/// ASCII, and a UTF-8 continuation byte never equals one; a `\verb`
/// delimiter, which may not be ASCII, is matched as a whole `char`). Tokens
/// are turned into char offsets at the end ([`to_chars`]).
///
/// The output sinks change what is recorded, never the path taken.
/// [`next_cont`], [`style_line`] and [`math_spans`] share delimiter handling.
struct Scanner<'a, 'o> {
    s: &'a str,
    b: &'a [u8],
    out: Option<&'o mut Scanned>,
    spans: Option<&'o mut Vec<InlineSpan>>,
    commands: Option<&'o mut Vec<Range<usize>>>,
}

impl<'a, 'o> Scanner<'a, 'o> {
    fn new(line: &'a str, out: Option<&'o mut Scanned>) -> Self {
        Scanner { s: line, b: line.as_bytes(), out, spans: None, commands: None }
    }

    fn emit(&mut self, range: Range<usize>, class: Class) {
        if range.is_empty() {
            return;
        }
        if let Some(out) = self.out.as_deref_mut() {
            out.tokens.push(Token { range, class });
        }
    }

    fn emit_bold(&mut self, range: Range<usize>) {
        if range.is_empty() {
            return;
        }
        if let Some(out) = self.out.as_deref_mut() {
            out.bold.push(range);
        }
    }

    fn command_end(&mut self, start: usize) -> usize {
        let end = self.name_end(start + 1);
        if let Some(commands) = &mut self.commands {
            if end > start + 1 {
                commands.push(start..end);
            }
        }
        end
    }

    /// The letters (and `@`) of a command name starting at `i`: where it ends.
    fn name_end(&self, mut i: usize) -> usize {
        while i < self.b.len() && (self.b[i].is_ascii_alphabetic() || self.b[i] == b'@') {
            i += 1;
        }
        i
    }

    /// Emit `\begin` or `\end` at `at` (the command ending at `cmd_end`) and
    /// its argument: the offset past it and the environment's name.
    fn begin_end(&mut self, at: usize, cmd_end: usize) -> (usize, Option<&'a str>) {
        self.emit(at..cmd_end, Class::Command);
        let Some((name, past)) = env_arg(self.b, cmd_end) else {
            return (cmd_end, None);
        };
        self.emit(name.start - 1..name.start, Class::Punct);
        self.emit(name.clone(), Class::EnvName);
        self.emit(past - 1..past, Class::Punct);
        (past, std::str::from_utf8(&self.b[name]).ok())
    }

    /// Whether `\end{NAME}` (or `\end {NAME}`) starts at `at`: the offset
    /// past it.
    fn end_of(&self, at: usize, name: &str) -> Option<usize> {
        if !self.b[at..].starts_with(b"\\end") || self.name_end(at + 1) != at + 4 {
            return None;
        }
        let (arg, past) = env_arg(self.b, at + 4)?;
        (&self.b[arg] == name.as_bytes()).then_some(past)
    }

    /// Where `\end{NAME}` first starts at or after `from`.
    fn find_end(&self, from: usize, name: &str) -> Option<usize> {
        let mut k = from;
        while let Some(p) = self.b[k..].windows(4).position(|w| w == b"\\end") {
            let at = k + p;
            if self.end_of(at, name).is_some() {
                return Some(at);
            }
            k = at + 1;
        }
        None
    }

    /// Where the closer of verbatim environment `k` starts on this line, the
    /// scan of the body being at `from`. `verbatim`, `lstlisting` and
    /// `minted` close at their `\end` anywhere on a line; the `comment`
    /// package only ends its block on a line that holds the `\end{comment}`
    /// alone (blanks around it allowed), never on the opener's line.
    fn verbatim_close(&self, from: usize, k: u8) -> Option<usize> {
        let name = VERBATIM_ENVS[usize::from(k)];
        if name != "comment" {
            return self.find_end(from, name);
        }
        let blank = |c: &u8| *c == b' ' || *c == b'\t';
        if from != 0 {
            return None;
        }
        let at = self.b.iter().position(|c| !blank(c))?;
        let past = self.end_of(at, name)?;
        self.b[past..].iter().all(blank).then_some(at)
    }

    /// The whole line, entered in `cont`: the state leaving it.
    fn run(mut self, cont: TexCont) -> TexCont {
        let n = self.b.len();
        let mut i = 0;
        let mut state = cont;
        // Entered inside a region: finish it first.
        if let TexCont::Verbatim(k) = state {
            match self.verbatim_close(0, k) {
                Some(at) => {
                    self.emit(0..at, Class::Verbatim);
                    let cmd_end = at + 4;
                    i = self.begin_end(at, cmd_end).0;
                    state = TexCont::None;
                }
                None => {
                    self.emit(0..n, Class::Verbatim);
                    return state;
                }
            }
        } else if let Some(closer) = Closer::of(state) {
            match self.math(0, 0, closer) {
                Some(end) => {
                    i = end;
                    state = TexCont::None;
                }
                None => return state,
            }
        }

        // Brace depth on this line, and where a sectioning argument opened
        // (the depth outside it), if one is open.
        let mut depth = 0usize;
        let mut bold: Option<(usize, usize)> = None;
        // Just after a sectioning command, before its `{`: inside its `[…]`
        // when the first count is above zero, and inside that many brace
        // groups in it (which hide a `]`) by the second.
        let mut section: Option<(usize, usize)> = None;
        // A verbatim environment whose body starts on the next line. Once
        // set, the rest of the line is its options: coloured as TeX, but
        // nothing in them opens a region or replaces this as the carry.
        let mut verbatim_next: Option<u8> = None;

        while i < n {
            let c = self.b[i];
            if let Some((brackets, braces)) = section {
                section = match c {
                    b' ' | b'\t' => section,
                    b'[' if braces == 0 => Some((brackets + 1, 0)),
                    b']' if brackets > 0 && braces == 0 => Some((brackets - 1, 0)),
                    b'{' if brackets > 0 => Some((brackets, braces + 1)),
                    b'}' if brackets > 0 && braces > 0 => Some((brackets, braces - 1)),
                    b'{' => section,
                    _ if brackets > 0 => section,
                    _ => None,
                };
            }
            match c {
                b'%' => {
                    if let Some((from, _)) = bold.take() {
                        self.emit_bold(from..i);
                    }
                    self.emit(i..n, Class::Comment);
                    i = n;
                }
                b'\\' => {
                    let name_end = self.command_end(i);
                    if name_end == i + 1 {
                        // A control symbol, or a lone `\` at the end of the line.
                        let sym = self.b.get(i + 1).copied();
                        match sym {
                            Some(b'(') => match self.math(i, 2, Closer::Paren) {
                                Some(end) => i = end,
                                None => i = n,
                            },
                            Some(b'[') => match self.math(i, 2, Closer::Bracket) {
                                Some(end) => i = end,
                                None => {
                                    state = TexCont::DisplayBracket;
                                    i = n;
                                }
                            },
                            Some(_) => {
                                // The whole character: `\é` is one symbol.
                                let w = utf8_width(self.b[i + 1]);
                                self.emit(i..i + 1 + w, Class::Command);
                                i += 1 + w;
                            }
                            None => {
                                self.emit(i..i + 1, Class::Command);
                                i += 1;
                            }
                        }
                        continue;
                    }
                    let name = &self.b[i + 1..name_end];
                    match name {
                        b"verb" => {
                            i = self.verb(i, name_end);
                        }
                        b"begin" => {
                            let at = i;
                            let arg = env_arg(self.b, name_end);
                            let env = arg.as_ref().and_then(|(r, _)| std::str::from_utf8(&self.b[r.clone()]).ok());
                            if let Some(k) = env.and_then(|e| MATH_ENVS.iter().position(|m| *m == e)) {
                                let past = arg.map_or(name_end, |(_, past)| past);
                                match self.math(at, past - at, Closer::Env(k as u8)) {
                                    Some(end) => i = end,
                                    None => {
                                        state = TexCont::MathEnv(k as u8);
                                        i = n;
                                    }
                                }
                                continue;
                            }
                            let (past, env) = self.begin_end(at, name_end);
                            i = past;
                            if let Some(k) = env.and_then(|e| VERBATIM_ENVS.iter().position(|v| *v == e)) {
                                let k = k as u8;
                                if body_starts_next_line(k) {
                                    verbatim_next.get_or_insert(k);
                                    // The options still get TeX highlighting,
                                    // but the opener's options stay raw.
                                    self.spans = None;
                                    continue;
                                }
                                // The rest of the line is the body, up to
                                // its own `\end`.
                                match self.verbatim_close(i, k) {
                                    Some(end_at) => {
                                        self.emit(i..end_at, Class::Verbatim);
                                        i = self.begin_end(end_at, end_at + 4).0;
                                    }
                                    None => {
                                        self.emit(i..n, Class::Verbatim);
                                        if let Some((from, _)) = bold.take() {
                                            self.emit_bold(from..n);
                                        }
                                        return TexCont::Verbatim(verbatim_next.unwrap_or(k));
                                    }
                                }
                            }
                        }
                        b"end" => {
                            i = self.begin_end(i, name_end).0;
                        }
                        _ => {
                            let mut end = name_end;
                            let is_section = SECTIONING.iter().any(|s| s.as_bytes() == name);
                            if is_section && self.b.get(end) == Some(&b'*') {
                                end += 1;
                            }
                            self.emit(i..end, Class::Command);
                            if is_section && bold.is_none() {
                                section = Some((0, 0));
                            }
                            i = end;
                        }
                    }
                }
                b'$' => {
                    if self.b.get(i + 1) == Some(&b'$') {
                        match self.math(i, 2, Closer::Dollars) {
                            Some(end) => i = end,
                            None => {
                                state = TexCont::DisplayDollars;
                                i = n;
                            }
                        }
                    } else {
                        match self.math(i, 1, Closer::Dollar) {
                            Some(end) => i = end,
                            None => i = n,
                        }
                    }
                }
                b'{' => {
                    self.emit(i..i + 1, Class::Punct);
                    if matches!(section, Some((0, _))) {
                        section = None;
                        bold = Some((i + 1, depth));
                    }
                    depth += 1;
                    i += 1;
                }
                b'}' => {
                    depth = depth.saturating_sub(1);
                    if let Some((from, outer)) = bold {
                        if depth == outer {
                            self.emit_bold(from..i);
                            bold = None;
                        }
                    }
                    self.emit(i..i + 1, Class::Punct);
                    i += 1;
                }
                b'[' | b']' | b'&' | b'~' => {
                    self.emit(i..i + 1, Class::Punct);
                    i += 1;
                }
                _ => i += 1,
            }
        }
        if let Some((from, _)) = bold {
            self.emit_bold(from..n);
        }
        // Whatever the options opened ended with them: the body is next.
        verbatim_next.map_or(state, TexCont::Verbatim)
    }

    /// `\verb` at `at` (the name ends at `name_end`): an optional `*`, then
    /// a delimiter, the body, and the same delimiter. All of it is verbatim;
    /// with no closing delimiter, to the end of the line. Returns where the
    /// scan goes on.
    fn verb(&mut self, at: usize, name_end: usize) -> usize {
        let (end, verbatim) = self.verb_end(name_end);
        self.emit(at..end, if verbatim { Class::Verbatim } else { Class::Command });
        end
    }

    /// Where `\verb` whose name ends at `name_end` ends, and whether it has a
    /// body. The delimiter is any character but a blank or a letter, Unicode
    /// included (`\verb§a%b§`), after an optional `*` (the starred form).
    /// Without a delimiter it is just the command, `*` included.
    fn verb_end(&self, name_end: usize) -> (usize, bool) {
        let mut d = name_end;
        if self.b.get(d) == Some(&b'*') {
            d += 1;
        }
        let Some(delim) = self.s[d..].chars().next() else {
            return (d, false);
        };
        if delim.is_whitespace() || delim.is_alphabetic() {
            return (d, false);
        }
        let body = d + delim.len_utf8();
        let end = self.s[body..].find(delim).map_or(self.b.len(), |p| body + p + delim.len_utf8());
        (end, true)
    }

    /// A math region starting at `from`, whose opener is `skip` bytes long
    /// (none for a line entered inside it). Emits it, and any comment in it,
    /// and returns the offset past its closer, or `None` when it runs to the
    /// end of the line.
    fn math(&mut self, from: usize, skip: usize, closer: Closer) -> Option<usize> {
        let n = self.b.len();
        let mut i = from + skip;
        while i < n {
            match self.b[i] {
                b'%' => {
                    self.emit(from..i, Class::Math);
                    self.emit(i..n, Class::Comment);
                    return None;
                }
                b'\\' => {
                    if let Closer::Env(k) = closer {
                        if let Some(end) = self.end_of(i, MATH_ENVS[usize::from(k)]) {
                            return self.closed_math(from, skip, i, end, closer);
                        }
                    }
                    let next = self.b.get(i + 1).copied();
                    match (closer, next) {
                        (Closer::Paren, Some(b')')) | (Closer::Bracket, Some(b']')) => {
                            return self.closed_math(from, skip, i, i + 2, closer);
                        }
                        (_, Some(c)) if c.is_ascii_alphabetic() || c == b'@' => {
                            let name_end = self.command_end(i);
                            // A `\verb` is skipped whole: no `%` or closer
                            // inside it counts.
                            i = if &self.b[i + 1..name_end] == b"verb" { self.verb_end(name_end).0 } else { name_end };
                        }
                        (_, Some(c)) => i += 1 + utf8_width(c),
                        (_, None) => i += 1,
                    }
                }
                b'$' => match closer {
                    Closer::Dollar => {
                        return self.closed_math(from, skip, i, i + 1, closer);
                    }
                    Closer::Dollars if self.b.get(i + 1) == Some(&b'$') => {
                        return self.closed_math(from, skip, i, i + 2, closer);
                    }
                    _ => i += 1,
                },
                _ => i += 1,
            }
        }
        self.emit(from..n, Class::Math);
        None
    }

    fn closed_math(&mut self, from: usize, skip: usize, close: usize, end: usize, closer: Closer) -> Option<usize> {
        self.emit(from..end, Class::Math);
        if let Some(spans) = self.spans.as_deref_mut() {
            let display = match closer {
                Closer::Dollar | Closer::Paren => false,
                Closer::Dollars | Closer::Bracket => true,
                Closer::Env(k) => MATH_ENVS[usize::from(k)] != "math",
            };
            if display && self.b[..from].iter().rev().all(|b| matches!(b, b' ' | b'\t')) {
                // A leading display opener keeps even later math on this line raw.
                self.spans = None;
            } else if !matches!(closer, Closer::Env(_)) {
                let inner = from + skip..close;
                if !self.s[inner.clone()].trim().is_empty() {
                    spans.push(InlineSpan { kind: Inline::Latex, outer: from..end, inner });
                }
            }
        }
        Some(end)
    }
}

/// The byte length of the UTF-8 character that starts with `first`.
fn utf8_width(first: u8) -> usize {
    match first {
        0x00..=0x7f => 1,
        0xc0..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xff => 4,
        // A continuation byte cannot start a character of a `&str`.
        _ => 1,
    }
}

/// Turn the byte offsets of a scan into char offsets. Tokens and bold ranges
/// are each in increasing order, so one walk serves each list.
fn to_chars(line: &str, out: &mut Scanned) {
    if line.is_ascii() {
        return;
    }
    let mut map = CharOf::new(line);
    for token in &mut out.tokens {
        token.range = map.at(token.range.start)..map.at(token.range.end);
    }
    let mut map = CharOf::new(line);
    for range in &mut out.bold {
        *range = map.at(range.start)..map.at(range.end);
    }
}

/// A monotone byte → char offset map: each query starts where the last one
/// stopped.
struct CharOf<'a> {
    b: &'a [u8],
    byte: usize,
    char: usize,
}

impl<'a> CharOf<'a> {
    fn new(line: &'a str) -> Self {
        CharOf { b: line.as_bytes(), byte: 0, char: 0 }
    }

    fn at(&mut self, byte: usize) -> usize {
        debug_assert!(byte >= self.byte);
        while self.byte < byte {
            if self.b[self.byte] & 0xc0 != 0x80 {
                self.char += 1;
            }
            self.byte += 1;
        }
        // Past a char's lead byte the count already includes it; offsets
        // from the scanner always fall on char boundaries.
        self.char
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::schema::GlyphConfig;
    use crate::render::conceal::{ConcealCtx, ConcealMap};
    use crate::render::markdown::block::BlockKind;

    #[test]
    fn math_spans_cover_delimiters_and_body() {
        for (line, outer, inner) in [
            ("$x$", 0..3, 1..2),
            (r"\(x\)", 0..5, 2..3),
            (r"see \[x\] here", 4..9, 6..7),
            ("a $$x$$ b", 2..7, 4..5),
            (r"\% $x$", 3..6, 4..5),
            ("é🙂 $λ$", 3..6, 4..5),
            (r"$\verb|$|$", 0..10, 1..9),
            (r"$a\$b$", 0..6, 1..5),
        ] {
            let spans = math_spans(line, TexCont::None);
            assert_eq!(spans.len(), 1, "{line:?}");
            assert_eq!(spans[0].kind, Inline::Latex);
            assert_eq!((spans[0].outer.clone(), spans[0].inner.clone()), (outer, inner), "{line:?}");
        }

        let spans = math_spans(r"$a$\(b\)", TexCont::None);
        assert_eq!(spans.iter().map(|span| span.outer.clone()).collect::<Vec<_>>(), [0..3, 3..8]);
    }

    #[test]
    fn math_spans_skip_raw_source() {
        for line in [
            r"\$5 and \$6", "$x", r"\(x", "% $x$", "$x % y$", r"\verb|$x$|",
            r"\verb§$x$§", r"\begin{verbatim} $x$", r"\begin{minted}{tex} $x$",
            "$$x$$", " \t$$x$$ b", r" \[x\]", "a $$x", r"a \[x", "$$", "$ $",
            "a $$$$", r"\(\)", r"a \[ \]", r"a \[x $$", r"a $$x\]",
        ] {
            assert!(math_spans(line, TexCont::None).is_empty(), "{line:?}");
        }
        for (entering, line) in [
            (TexCont::DisplayBracket, r"\] and $y$"),
            (TexCont::DisplayDollars, "$$ and $y$"),
            (TexCont::MathEnv(0), r"\end{equation} and $y$"),
            (TexCont::Verbatim(0), r"\end{verbatim} and $y$"),
            (TexCont::MathEnv(u8::MAX), "$y$"),
            (TexCont::Verbatim(u8::MAX), "$y$"),
        ] {
            assert!(math_spans(line, entering).is_empty(), "{line:?}");
        }
    }

    #[test]
    fn math_spans_keep_lines_with_leading_display_openers_raw() {
        for line in [
            r"\[x\] more", "$$x$$ more",
            r" \[x\] and $y$", "\t$$x$$ and $y$",
            r"\begin{equation}x\end{equation} and $y$",
            r"\begin{align*}x\end{align*} and $y$",
        ] {
            assert!(math_spans(line, TexCont::None).is_empty(), "{line:?}");
        }
    }

    #[test]
    fn math_spans_resume_after_regions_opened_and_closed_on_the_line() {
        for line in [
            r"\begin{verbatim} $x$ \end{verbatim} $y$",
            r"see \begin{equation} $x$ \end{equation} $y$",
            r"\begin{math} x \end{math} $y$",
        ] {
            let spans = math_spans(line, TexCont::None);
            assert_eq!(spans.len(), 1, "{line:?}");
            assert_eq!(spans[0].outer, line.len() - 3..line.len(), "{line:?}");
        }

        let line = r"see \[a \verb|\]| b\] $y$";
        let spans = math_spans(line, TexCont::None);
        assert_eq!(spans.len(), 2);
        assert_eq!(&line[spans[0].inner.clone()], r"a \verb|\]| b");
        assert_eq!(&line[spans[1].inner.clone()], "y");
    }

    #[test]
    fn math_spans_are_ordered_and_in_bounds() {
        let alphabet = ['$', '\\', '(', ')', '{', '}', '[', ']', '%', 'a', ' ', 'x', 'é', '🙂'];
        let mut seed = 0x9e3779b97f4a7c15u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed as usize
        };
        for _ in 0..4000 {
            let len = next() % 80;
            let line: String = (0..len).map(|_| alphabet[next() % alphabet.len()]).collect();
            let (scanned, _) = scan(&line, TexCont::None);
            let mut end = 0;
            for span in math_spans(&line, TexCont::None) {
                assert!(end <= span.outer.start && span.outer.end <= len, "{line:?}: {:?} inside {:?}", span.inner, span.outer);
                assert!(span.outer.start < span.inner.start && span.inner.start < span.inner.end
                    && span.inner.end < span.outer.end, "{line:?}: {:?} inside {:?}", span.inner, span.outer);
                assert!(scanned.tokens.iter().any(|token| token.class == Class::Math && token.range == span.outer),
                    "{line:?}: {:?} inside {:?}", span.inner, span.outer);
                end = span.outer.end;
            }
        }
    }

    #[test]
    fn math_spans_render_through_conceal_map() {
        let line = r"Let $\alpha + \beta$ be 🙂 \(λ + \usermacro + \$\)";
        let theme = Theme::default();
        let ctx = ConcealCtx { glyphs: &GlyphConfig::default(), theme: &theme, measure: 80, tab_width: 2 };
        let spans = math_spans(line, TexCont::None);
        let map = ConcealMap::build(line, &BlockKind::Paragraph, &spans, &ctx);
        assert_eq!(map.render(line, &style_line(line, TexCont::None, &theme)).0,
            r"Let α + β be 🙂 λ + \usermacro + $");
    }

    /// Each token of `line` entered in `cont`, as (text, class), and the
    /// state leaving it.
    fn toks(line: &str, cont: TexCont) -> (Vec<(String, Class)>, TexCont) {
        let (scanned, next) = scan(line, cont);
        let text = |r: &Range<usize>| line.chars().skip(r.start).take(r.len()).collect::<String>();
        (scanned.tokens.iter().map(|t| (text(&t.range), t.class)).collect(), next)
    }

    fn body(line: &str) -> Vec<(String, Class)> {
        toks(line, TexCont::None).0
    }

    fn t(s: &str, c: Class) -> (String, Class) {
        (s.to_string(), c)
    }

    use Class::*;

    #[test]
    fn commands_and_control_symbols() {
        assert_eq!(body(r"a \emph x"), [t(r"\emph", Command)]);
        assert_eq!(body(r"\@name x"), [t(r"\@name", Command)]);
        assert_eq!(body(r"a\\b"), [t(r"\\", Command)]);
        assert_eq!(body(r"\, \{ \é"), [t(r"\,", Command), t(r"\{", Command), t(r"\é", Command)]);
        // A lone `\` at the end of a line.
        assert_eq!(body("x \\"), [t("\\", Command)]);
        // `\\` then a real comment.
        assert_eq!(body(r"a \\% c"), [t(r"\\", Command), t("% c", Comment)]);
    }

    #[test]
    fn a_percent_is_a_comment_unless_escaped() {
        assert_eq!(body(r"50\% off % note"), [t(r"\%", Command), t("% note", Comment)]);
        assert_eq!(body("% all of it {x} $y$"), [t("% all of it {x} $y$", Comment)]);
        assert_eq!(body(r"\%"), [t(r"\%", Command)]);
    }

    #[test]
    fn punctuation() {
        assert_eq!(
            body("a & b ~ [o] {x}"),
            [t("&", Punct), t("~", Punct), t("[", Punct), t("]", Punct), t("{", Punct), t("}", Punct)]
        );
    }

    #[test]
    fn begin_and_end_name_the_environment() {
        assert_eq!(
            body(r"\begin{document}"),
            [t(r"\begin", Command), t("{", Punct), t("document", EnvName), t("}", Punct)]
        );
        assert_eq!(
            body(r"\end{itemize}"),
            [t(r"\end", Command), t("{", Punct), t("itemize", EnvName), t("}", Punct)]
        );
        // No argument: a command and nothing else.
        assert_eq!(body(r"\begin x"), [t(r"\begin", Command)]);
    }

    #[test]
    fn a_sectioning_argument_is_bold_with_nested_braces() {
        let line = r"\section{A {B} C} rest";
        let (scanned, _) = scan(line, TexCont::None);
        assert_eq!(scanned.bold, vec![(9..16)], "A {{B}} C");
        assert_eq!(body(line)[0], t(r"\section", Command));
        // Starred, with a short title, an inner command.
        let line = r"\subsection*[S]{Long \emph{x}} y";
        let (scanned, _) = scan(line, TexCont::None);
        let bold: Vec<String> =
            scanned.bold.iter().map(|r| line.chars().skip(r.start).take(r.len()).collect()).collect();
        assert_eq!(bold, [r"Long \emph{x}"]);
        assert_eq!(body(line)[0], t(r"\subsection*", Command));
        // Unclosed: bold to the end of the line, or to a comment.
        assert_eq!(scan(r"\title{Open", TexCont::None).0.bold, vec![(7..11)]);
        assert_eq!(scan(r"\title{Open % c", TexCont::None).0.bold, vec![(7..12)]);
        // Not a sectioning command, or no brace after it: nothing bold.
        assert!(scan(r"\emph{x}", TexCont::None).0.bold.is_empty());
        assert!(scan(r"\section x {y}", TexCont::None).0.bold.is_empty());
        assert!(scan(r"\sectionx{y}", TexCont::None).0.bold.is_empty());
    }

    #[test]
    fn sectioning_is_drawn_bold_in_the_text_colour() {
        let theme = Theme::default();
        let spans = style_line(r"\section{Intro} x", TexCont::None, &theme);
        let intro = spans.iter().find(|s| s.range == (9..14)).unwrap();
        assert_eq!(intro.style.fg, theme.text);
        assert!(intro.style.attrs.bold);
        let rest = spans.last().unwrap();
        assert!(!rest.style.attrs.bold, "{spans:?}");
    }

    #[test]
    fn inline_math_on_one_line() {
        assert_eq!(body(r"a $x^2 + \alpha$ b"), [t(r"$x^2 + \alpha$", Math)]);
        assert_eq!(body(r"\(x\) y"), [t(r"\(x\)", Math)]);
        assert_eq!(body(r"$a$$b$"), [t("$a$", Math), t("$b$", Math)]);
        // `\$` closes nothing, inside or out.
        assert_eq!(body(r"$a \$ b$"), [t(r"$a \$ b$", Math)]);
        assert_eq!(body(r"costs \$5"), [t(r"\$", Command)]);
        // A comment ends the math on that line.
        assert_eq!(body("$a % b$"), [t("$a ", Math), t("% b$", Comment)]);
    }

    #[test]
    fn an_unclosed_dollar_is_math_to_the_end_of_its_line_only() {
        assert_eq!(toks("a $x + y", TexCont::None), (vec![t("$x + y", Math)], TexCont::None));
        assert_eq!(toks(r"\(x", TexCont::None), (vec![t(r"\(x", Math)], TexCont::None));
    }

    #[test]
    fn display_dollars_across_lines() {
        assert_eq!(toks("$$", TexCont::None), (vec![t("$$", Math)], TexCont::DisplayDollars));
        assert_eq!(toks(r"x = \frac{a}{b} $", TexCont::DisplayDollars), (vec![t(r"x = \frac{a}{b} $", Math)], TexCont::DisplayDollars));
        assert_eq!(toks(r"\$$ y", TexCont::DisplayDollars), (vec![t(r"\$$ y", Math)], TexCont::DisplayDollars));
        assert_eq!(toks("$$ then {t}", TexCont::DisplayDollars), (vec![t("$$", Math), t("{", Punct), t("}", Punct)], TexCont::None));
        assert_eq!(toks("$$x$$ y", TexCont::None), (vec![t("$$x$$", Math)], TexCont::None));
        // A comment inside display math is a comment, and the math goes on.
        assert_eq!(toks("a % $$", TexCont::DisplayDollars), (vec![t("a ", Math), t("% $$", Comment)], TexCont::DisplayDollars));
    }

    #[test]
    fn display_brackets_across_lines() {
        assert_eq!(toks(r"see \[ x", TexCont::None), (vec![t(r"\[ x", Math)], TexCont::DisplayBracket));
        // `$$` does not close `\[`.
        assert_eq!(toks("y $$", TexCont::DisplayBracket), (vec![t("y $$", Math)], TexCont::DisplayBracket));
        assert_eq!(toks(r"z \] after \x", TexCont::DisplayBracket), (vec![t(r"z \]", Math), t(r"\x", Command)], TexCont::None));
        assert_eq!(body(r"\[x\]"), [t(r"\[x\]", Math)]);
    }

    #[test]
    fn math_environments() {
        let (toks1, next) = toks(r"\begin{align*}", TexCont::None);
        assert_eq!(toks1, [t(r"\begin{align*}", Math)]);
        let k = MATH_ENVS.iter().position(|e| *e == "align*").unwrap() as u8;
        assert_eq!(next, TexCont::MathEnv(k));
        assert_eq!(toks(r"a &= b \\", next), (vec![t(r"a &= b \\", Math)], next));
        // Only its own `\end` closes it.
        assert_eq!(toks(r"\begin{aligned} \end{aligned} \end{align}", next).1, next);
        assert_eq!(toks(r"\end{align*} text", next), (vec![t(r"\end{align*}", Math)], TexCont::None));
        assert_eq!(body(r"\begin{equation}E=mc^2\end{equation}."), [t(r"\begin{equation}E=mc^2\end{equation}", Math)]);
        // Not a math environment: an ordinary one.
        assert_eq!(body(r"\begin{alignx}")[2], t("alignx", EnvName));
    }

    #[test]
    fn a_verbatim_body_is_left_alone_until_its_own_end() {
        let k = TexCont::Verbatim(0);
        assert_eq!(
            toks(r"\begin{verbatim}", TexCont::None),
            (vec![t(r"\begin", Command), t("{", Punct), t("verbatim", EnvName), t("}", Punct)], k)
        );
        assert_eq!(toks(r"body % $x$ \cmd {", k), (vec![t(r"body % $x$ \cmd {", Verbatim)], k));
        assert_eq!(toks(r"\end{lstlisting} \end{verbatim*}", k).1, k);
        assert_eq!(toks("", k), (vec![], k));
        assert_eq!(
            toks(r"x \end{verbatim} % c", k),
            (
                vec![t("x ", Verbatim), t(r"\end", Command), t("{", Punct), t("verbatim", EnvName), t("}", Punct), t("% c", Comment)],
                TexCont::None
            )
        );
        // The rest of the opener's line is body too, as in Neovim.
        assert_eq!(toks(r"\begin{verbatim} %same", TexCont::None).0.last(), Some(&t(" %same", Verbatim)));
        // Opened and closed on one line.
        assert_eq!(toks(r"\begin{verbatim}$x\end{verbatim}$y$", TexCont::None).0[4..], [
            t("$x", Verbatim), t(r"\end", Command), t("{", Punct), t("verbatim", EnvName), t("}", Punct), t("$y$", Math)
        ]);
    }

    #[test]
    fn verbatim_kinds() {
        for (i, env) in VERBATIM_ENVS.iter().enumerate() {
            let next = toks(&format!(r"\begin{{{env}}}"), TexCont::None).1;
            assert_eq!(next, TexCont::Verbatim(i as u8), "{env}");
            assert_eq!(toks(&format!(r"\end{{{env}}}"), next).1, TexCont::None, "{env}");
        }
        // A listing's options or a minted language are on the opener line,
        // read as TeX; the body starts below.
        let (tokens, next) = toks(r"\begin{minted}{python} % lang", TexCont::None);
        assert!(matches!(next, TexCont::Verbatim(_)));
        assert_eq!(tokens.last(), Some(&t("% lang", Comment)));
        assert_eq!(tokens[4..6], [t("{", Punct), t("}", Punct)]);
    }

    #[test]
    fn an_unclosed_verbatim_carries_to_the_end_of_the_file() {
        let mut cont = TexCont::None;
        for line in [r"\begin{verbatim}", "a", r"\end{verb}", "$x", r"\section{y}", ""] {
            cont = next_cont(line, cont);
            assert_eq!(cont, TexCont::Verbatim(0), "{line:?}");
        }
    }

    #[test]
    fn verb_with_any_delimiter() {
        assert_eq!(body(r"\verb|x%y| after % c"), [t(r"\verb|x%y|", Verbatim), t("% c", Comment)]);
        assert_eq!(body(r"\verb+a$b+ z"), [t(r"\verb+a$b+", Verbatim)]);
        assert_eq!(body(r"\verb*!a b! z"), [t(r"\verb*!a b!", Verbatim)]);
        // Unclosed: verbatim to the end of the line, nothing carried.
        assert_eq!(toks(r"\verb|x % y", TexCont::None), (vec![t(r"\verb|x % y", Verbatim)], TexCont::None));
        // `\verbatim` is another command; `\verb` with no delimiter a command.
        assert_eq!(body(r"\verbatim x"), [t(r"\verbatim", Command)]);
        assert_eq!(body(r"\verb"), [t(r"\verb", Command)]);
    }

    #[test]
    fn non_ascii_text_counts_in_chars() {
        let line = "é \\section{ü} ç % ö";
        let (scanned, _) = scan(line, TexCont::None);
        let text = |r: &Range<usize>| line.chars().skip(r.start).take(r.len()).collect::<String>();
        let got: Vec<String> = scanned.tokens.iter().map(|t| text(&t.range)).collect();
        assert_eq!(got, ["\\section", "{", "}", "% ö"]);
        assert_eq!(text(&scanned.bold[0]), "ü");
    }

    #[test]
    fn spans_cover_the_line_in_the_theme_slots() {
        let theme = Theme::default();
        let line = r"\cmd{x} % c $m$";
        let spans = style_line(line, TexCont::None, &theme);
        assert_eq!(spans.first().unwrap().range.start, 0);
        assert_eq!(spans.last().unwrap().range.end, line.chars().count());
        for w in spans.windows(2) {
            assert_eq!(w[0].range.end, w[1].range.start);
        }
        assert_eq!(spans[0].style.fg, theme.syntax_keyword);
        assert_eq!(spans[1].style.fg, theme.syntax_punct);
        assert_eq!(spans.last().unwrap().style.fg, theme.syntax_comment);
        let verb = style_line(r"\verb|x|", TexCont::None, &theme);
        assert_eq!((verb[0].style.fg, verb[0].style.bg), (theme.code, theme.code_bg));
        let math = style_line("$x$", TexCont::None, &theme);
        assert_eq!((math[0].style.fg, math[0].style.bg), (theme.code, Color::None));
        let env = style_line(r"\begin{x}", TexCont::None, &theme);
        assert_eq!(env[2].style.fg, theme.syntax_function);
        assert!(style_line("", TexCont::None, &theme).is_empty());
    }

    /// [`toks`], after checking that the classifier's [`next_cont`] leaves
    /// the line in the state the styling scan does.
    fn both(line: &str, cont: TexCont) -> (Vec<(String, Class)>, TexCont) {
        let got = toks(line, cont);
        assert_eq!(next_cont(line, cont), got.1, "next_cont vs scan on {line:?} in {cont:?}");
        got
    }

    fn verbatim_of(env: &str) -> TexCont {
        TexCont::Verbatim(VERBATIM_ENVS.iter().position(|e| *e == env).unwrap() as u8)
    }

    // Review fixes (PR #206). Each test is the reviewer's input plus the
    // carry it leaves.

    #[test]
    fn listing_options_open_nothing() {
        let lst = verbatim_of("lstlisting");
        let (tokens, next) = both(r"\begin{lstlisting}[escapeinside={$$}{@@}]", TexCont::None);
        assert_eq!(next, lst);
        // The options are still read as TeX for colour.
        assert_eq!(tokens[..4], [t(r"\begin", Command), t("{", Punct), t("lstlisting", EnvName), t("}", Punct)]);
        assert_eq!(both("x = $a$ % c", next), (vec![t("x = $a$ % c", Verbatim)], lst));
        assert_eq!(both(r"\end{lstlisting} \x", next), (vec![t(r"\end", Command), t("{", Punct), t("lstlisting", EnvName), t("}", Punct), t(r"\x", Command)], TexCont::None));
        // Nothing else on the opener line takes over the carry either.
        for opener in [
            r"\begin{lstlisting}[a] \[",
            r"\begin{lstlisting} $$",
            r"\begin{lstlisting} % c",
            r"\begin{lstlisting} \begin{align}",
            r"\begin{lstlisting} \begin{verbatim}",
            r"\begin{lstlisting} \begin{minted}",
        ] {
            assert_eq!(both(opener, TexCont::None).1, lst, "{opener:?}");
        }
        assert_eq!(both(r"\begin{minted}{tex} \[", TexCont::None).1, verbatim_of("minted"));
    }

    #[test]
    fn verb_inside_math_is_consumed_whole() {
        assert_eq!(
            both(r"\[\hbox{\verb|%|}\] then \x", TexCont::None),
            (vec![t(r"\[\hbox{\verb|%|}\]", Math), t(r"\x", Command)], TexCont::None)
        );
        assert_eq!(both(r"$\verb|$|$ y", TexCont::None), (vec![t(r"$\verb|$|$", Math)], TexCont::None));
        // Entered inside display math: the `\]` in the `\verb` closes nothing.
        assert_eq!(both(r"\verb|\]| \] z", TexCont::DisplayBracket), (vec![t(r"\verb|\]| \]", Math)], TexCont::None));
        let eq = TexCont::MathEnv(0);
        assert_eq!(both(r"\verb+\end{equation}+ %", eq), (vec![t(r"\verb+\end{equation}+ ", Math), t("%", Comment)], eq));
    }

    #[test]
    fn spaces_before_an_environment_argument() {
        let eq = TexCont::MathEnv(MATH_ENVS.iter().position(|e| *e == "equation").unwrap() as u8);
        assert_eq!(both(r"\begin {equation}", TexCont::None), (vec![t(r"\begin {equation}", Math)], eq));
        assert_eq!(both(r"x \end {equation} y", eq), (vec![t(r"x \end {equation}", Math)], TexCont::None));
        assert_eq!(both("\\end\t{equation}", eq).1, TexCont::None);
        assert_eq!(both(r"\begin {equation}x\end  {equation}.", TexCont::None).1, TexCont::None);
        // The name must still match exactly.
        assert_eq!(both(r"\end {equation*}", eq).1, eq);
        assert_eq!(both(r"\endx{equation}", eq).1, eq);
        // Every kind of environment.
        assert_eq!(
            both(r"\begin {document}", TexCont::None),
            (vec![t(r"\begin", Command), t("{", Punct), t("document", EnvName), t("}", Punct)], TexCont::None)
        );
        let v = verbatim_of("verbatim");
        assert_eq!(both(r"\begin {verbatim}", TexCont::None).1, v);
        assert_eq!(both(r"a \end {verbatim} \x", v), (vec![t("a ", Verbatim), t(r"\end", Command), t("{", Punct), t("verbatim", EnvName), t("}", Punct), t(r"\x", Command)], TexCont::None));
        let lst = verbatim_of("lstlisting");
        assert_eq!(both(r"\begin	{lstlisting}", TexCont::None).1, lst);
        assert_eq!(both(r"\end {lstlisting}", lst).1, TexCont::None);
        assert_eq!(both(r"  \end {comment}", verbatim_of("comment")).1, TexCont::None);
    }

    #[test]
    fn a_comment_block_closes_only_on_a_line_of_its_own() {
        let c = verbatim_of("comment");
        let line = r"The marker is \end{comment}, not this line.";
        assert_eq!(both(line, c), (vec![t(line, Verbatim)], c));
        assert_eq!(both(r"\end{comment} x", c).1, c);
        assert_eq!(both(r"\[ $$", c), (vec![t(r"\[ $$", Verbatim)], c));
        // Leading (and trailing) blanks are fine.
        assert_eq!(
            both("  \\end{comment}\t", c),
            (vec![t("  ", Verbatim), t(r"\end", Command), t("{", Punct), t("comment", EnvName), t("}", Punct)], TexCont::None)
        );
        assert_eq!(both(r"\end{comment}", c).1, TexCont::None);
        // Not on the opener's line either.
        assert_eq!(both(r"\begin{comment} \end{comment}", TexCont::None).1, c);
        // The other verbatim environments still close mid-line.
        assert_eq!(both(r"x \end{verbatim} y", verbatim_of("verbatim")).1, TexCont::None);
    }

    #[test]
    fn verb_takes_a_unicode_delimiter() {
        assert_eq!(
            both(r"\verb§a%b§ \emph{next}", TexCont::None),
            (vec![t(r"\verb§a%b§", Verbatim), t(r"\emph", Command), t("{", Punct), t("}", Punct)], TexCont::None)
        );
        assert_eq!(body(r"\verb*→x %→ \y"), [t(r"\verb*→x %→", Verbatim), t(r"\y", Command)]);
        assert_eq!(body("\\verb😀%😀 % c"), [t("\\verb😀%😀", Verbatim), t("% c", Comment)]);
        assert_eq!(body(r"\verb1x%1 \y"), [t(r"\verb1x%1", Verbatim), t(r"\y", Command)]);
        // A letter, Unicode or not, or a space, is no delimiter.
        assert_eq!(body(r"\verbé x"), [t(r"\verb", Command)]);
        assert_eq!(body(r"\verb*a%a"), [t(r"\verb*", Command), t("%a", Comment)]);
        assert_eq!(body("\\verb\u{a0}x"), [t(r"\verb", Command)]);
    }

    #[test]
    fn braces_protect_a_bracket_in_a_short_title() {
        let bold = |line: &str| -> Vec<String> {
            let (scanned, _) = scan(line, TexCont::None);
            assert_eq!(next_cont(line, TexCont::None), TexCont::None);
            scanned.bold.iter().map(|r| line.chars().skip(r.start).take(r.len()).collect()).collect()
        };
        assert_eq!(bold(r"\section[Short {]} title]{Long}"), ["Long"]);
        assert_eq!(bold(r"\section[{]}]{L} x"), ["L"]);
        assert_eq!(bold(r"\section[{{]}}]{L}"), ["L"]);
        assert_eq!(bold(r"\section[a]{L}"), ["L"]);
    }

    /// The classifier's shortcut and the full scan agree on the state.
    #[test]
    fn next_cont_matches_scan() {
        let lines = ["plain", r"\[", "$$", r"\begin{verbatim}", r"\end{verbatim}", r"\]", "% $$", r"\begin{align}", r"\end{align}", "",
            r"\begin{lstlisting}[$$]", r"\end {lstlisting}", r"  \end{comment}", r"x \end{comment}", r"\[\verb|\]|"];
        let conts = [TexCont::None, TexCont::DisplayDollars, TexCont::DisplayBracket, TexCont::MathEnv(2), TexCont::Verbatim(2), TexCont::Verbatim(3), TexCont::Verbatim(4)];
        for line in lines {
            for cont in conts {
                assert_eq!(next_cont(line, cont), scan(line, cont).1, "{line:?} in {cont:?}");
            }
        }
    }

    /// Arbitrary bytes never panic, and tokens stay in order and in bounds.
    #[test]
    fn never_panics_and_tokens_are_ordered() {
        let pool = ["\\", "%", "{", "}", "$", "$$", "[", "]", "\\[", "\\]", "\\(", "\\)", "\\verb", "|", "é", "a", " ",
            "\\begin{verbatim}", "\\end{verbatim}", "\\begin{align*}", "\\end{align*}", "\\section", "*", "\\begin", "{x",
            "§", "🙂", "\\end {verbatim}", "\\end{comment}", "\\begin{lstlisting}", "\\verb§", "\t"];
        let mut seed = 0x9e3779b97f4a7c15u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let conts = [TexCont::None, TexCont::DisplayDollars, TexCont::DisplayBracket, TexCont::MathEnv(3), TexCont::Verbatim(0), TexCont::Verbatim(4)];
        for _ in 0..4000 {
            let k = (next() % 10) as usize;
            let line: String = (0..k).map(|_| pool[(next() % pool.len() as u64) as usize]).collect();
            let cont = conts[(next() % conts.len() as u64) as usize];
            let (scanned, leaving) = scan(&line, cont);
            assert_eq!(leaving, next_cont(&line, cont), "{line:?}");
            let len = line.chars().count();
            let mut at = 0;
            for tok in &scanned.tokens {
                assert!(tok.range.start >= at && tok.range.end <= len && !tok.range.is_empty(), "{line:?}: {scanned:?}");
                at = tok.range.end;
            }
            for b in &scanned.bold {
                assert!(b.end <= len, "{line:?}");
            }
            let spans = style_line(&line, cont, &Theme::default());
            assert_eq!(spans.last().map_or(0, |s| s.range.end), len);
        }
    }
}
