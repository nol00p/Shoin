//! TeX highlighting, for `.tex` buffers ([`Syntax::Tex`]).
//!
//! A stub: every line is body text, styled as a `.txt` line is. The render
//! path already calls it for TeX lines, so the highlighter can grow here
//! without touching the Markdown styler.
//!
//! TODO(tex phase 1): commands, `\begin{…}`/`\end{…}`, brace and bracket
//! arguments, `%` comments, math regions, verbatim bodies left alone. See
//! `local/tex-spec.md`, "Highlighting".
//!
//! [`Syntax::Tex`]: crate::text::buffer::Syntax::Tex

use super::theme::{Attrs, Color, Style, Theme};
use super::StyledSpan;

/// The spans for one line of a TeX buffer, covering all of it (`len`
/// characters), as [`crate::render::markdown::style_line_with`] returns.
pub fn style_line(line: &str, theme: &Theme) -> Vec<StyledSpan> {
    let len = line.chars().count();
    if len == 0 {
        return Vec::new();
    }
    let base = Style { fg: theme.text, bg: Color::None, attrs: Attrs::default() };
    vec![StyledSpan { range: 0..len, style: base }]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_one_plain_span_for_now() {
        let theme = Theme::default();
        let spans = style_line("\\section{Intro} % $x$", &theme);
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].range, 0..21);
        assert_eq!(spans[0].style.fg, theme.text);
        assert!(style_line("", &theme).is_empty());
    }
}
