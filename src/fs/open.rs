//! Opening files.
//!
//! UTF-8 is required. Invalid bytes are REFUSED with a clear message rather
//! than lossily converted — the user is about to overwrite this file, and a
//! silent replacement-character substitution would destroy data on save.

use std::path::Path;

use anyhow::{anyhow, Result};
use ropey::Rope;

use crate::text::buffer::{LineEnding, Syntax};

pub struct Loaded {
    pub rope: Rope,
    pub line_ending: LineEnding,
    pub final_newline: bool,
    pub syntax: Syntax,
}

pub fn load(path: &Path, plain_text_exts: &[String]) -> Result<Loaded> {
    let bytes = std::fs::read(path)?;
    let syntax = syntax_for(path, plain_text_exts);
    decode(bytes, &path.display().to_string(), syntax)
}

/// Bytes that did not come from a file — piped in on stdin — as a buffer's
/// contents. `what` names them in the error.
pub fn decode(bytes: Vec<u8>, what: &str, syntax: Syntax) -> Result<Loaded> {
    let text = String::from_utf8(bytes).map_err(|e| {
        let pos = e.utf8_error().valid_up_to();
        anyhow!(
            "{} is not valid UTF-8 (first bad byte at offset {}). \
             Shoin refuses to open it rather than corrupt it on save.",
            what,
            pos
        )
    })?;

    let line_ending = detect_line_ending(&text);
    // An empty file has no line yet, and Neovim gives it 'eol': the lines
    // typed into it end in a newline, as a new file's do.
    let final_newline = text.is_empty() || text.ends_with('\n');

    // The rope always holds \n only; the original ending is reapplied on save.
    let mut normalized = if line_ending == LineEnding::Crlf {
        text.replace("\r\n", "\n")
    } else {
        text
    };
    // And every line ends in one, the last too: Neovim's lines, with
    // `final_newline` its 'eol', which the save consults for the bytes. So a
    // new empty last line is a line like any other, `abc` and `o` giving
    // `abc\n\n`, whatever the file had.
    if !final_newline {
        normalized.push('\n');
    }

    Ok(Loaded {
        rope: Rope::from_str(&normalized),
        line_ending,
        final_newline,
        syntax,
    })
}

/// Majority wins. A file with mixed endings is normalized on save to whichever
/// dominated on load.
pub fn detect_line_ending(text: &str) -> LineEnding {
    let crlf = text.matches("\r\n").count();
    let lf = text.matches('\n').count();
    // `lf` counts the \n inside every \r\n too, so bare LFs are lf - crlf.
    if crlf > lf.saturating_sub(crlf) {
        LineEnding::Crlf
    } else {
        LineEnding::Lf
    }
}

/// `.md`/`.markdown` → full Markdown; `.tex` → TeX; configured plain-text
/// extensions → reduced ruleset; anything else → no styling. Case-blind
/// throughout: `NOTES.MD` is Markdown and `Paper.TEX` is TeX.
pub fn syntax_for(path: &Path, plain_text_exts: &[String]) -> Syntax {
    let ext = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy().to_lowercase()))
        .unwrap_or_default();

    if ext == ".md" || ext == ".markdown" {
        Syntax::Markdown
    } else if ext == ".tex" {
        Syntax::Tex
    } else if plain_text_exts.iter().any(|e| e.eq_ignore_ascii_case(&ext)) {
        Syntax::PlainProse
    } else {
        Syntax::None
    }
}
