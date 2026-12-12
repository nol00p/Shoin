//! Terminal-cell layout for display TeX.

mod boxes;
mod parse;
pub(super) mod symbols;

#[cfg(test)]
mod tests;

/// Lay out the TeX of one display block with its delimiters removed and
/// lines joined with newlines. Each returned row is padded to the box width.
/// Empty, malformed, or too-wide input returns `None`.
#[cfg(test)]
pub fn layout(tex: &str, width: usize) -> Option<Vec<String>> {
    layout_with_origins(tex, width).map(|(rows, _)| rows)
}

pub(super) fn layout_with_origins(tex: &str, width: usize) -> Option<(Vec<String>, Vec<usize>)> {
    let formula = parse::Parser::new(tex, width).parse()?;
    (formula.width > 0 && formula.rows.iter().any(|row| !row.trim().is_empty()))
        .then(|| (formula.rows, formula.origins.into_iter().map(Option::unwrap_or_default).collect()))
}
