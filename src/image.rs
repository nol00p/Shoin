//! Images: recognising them, measuring them, and — where the terminal allows
//! it — drawing the actual pixels.
//!
//! An image reaches the editor the same way a note does, through `![[…]]`.
//! A picture embed reserves enough rows to fit the image. The measurements
//! and payload can be tested without a terminal that can draw the picture.
//!
//! Three deliberate limits:
//!
//!   * Dimensions are read from the file HEADER, never by decoding the image.
//!     A few dozen bytes answer the only question rendering asks (what shape
//!     is it), and a decoder would be a dependency plus a decompression bomb
//!     in the render path.
//!   * The bytes are sent to the terminal verbatim, in the file's own format.
//!     iTerm2's protocol takes PNG, JPEG and GIF as they are; kitty's takes
//!     only PNG (`f=100`), so a JPEG or GIF keeps its box but no pixels there.
//!   * A file that is not one of the formats here is not an image, even if it
//!     ends in `.png`. The header is the authority.

use std::path::Path;
use std::sync::Arc;

/// Extensions that get looked at as images. The header decides whether one
/// really is; this list only decides what is worth opening.
pub const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "bmp"];

/// True when a path names something worth probing as an image.
pub fn looks_like_image(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .is_some_and(|e| IMAGE_EXTENSIONS.contains(&e.as_str()))
}

/// What a header says: the pixel size, and whether the bytes can go to a
/// terminal as they are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Info {
    pub width: u32,
    pub height: u32,
    /// PNG, JPEG and GIF are what iTerm2's protocol accepts verbatim (kitty's
    /// takes PNG alone: `draw` holds the other two back there). A WEBP or BMP
    /// still measures — it just cannot be sent as pixels.
    pub sendable: bool,
}

/// Read the pixel dimensions out of an image header.
///
/// Returns `None` for anything unrecognised, which the caller shows as a
/// placeholder rather than an error: a file that is not an image is a broken
/// link, and `link.rs` has already said so by then.
pub fn probe(bytes: &[u8]) -> Option<Info> {
    png(bytes).or_else(|| gif(bytes)).or_else(|| jpeg(bytes)).or_else(|| bmp(bytes)).or_else(|| webp(bytes))
}

fn be32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

fn le32(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

/// PNG: an 8-byte signature, then an IHDR chunk whose first two fields are the
/// dimensions. Fixed offsets, so there is nothing to walk.
fn png(b: &[u8]) -> Option<Info> {
    const SIG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    if b.len() < 24 || !b.starts_with(SIG) || &b[12..16] != b"IHDR" {
        return None;
    }
    Some(Info { width: be32(&b[16..20]), height: be32(&b[20..24]), sendable: true })
}

/// GIF: `GIF87a`/`GIF89a` then two little-endian u16s.
fn gif(b: &[u8]) -> Option<Info> {
    if b.len() < 10 || (!b.starts_with(b"GIF87a") && !b.starts_with(b"GIF89a")) {
        return None;
    }
    let w = u16::from_le_bytes([b[6], b[7]]) as u32;
    let h = u16::from_le_bytes([b[8], b[9]]) as u32;
    Some(Info { width: w, height: h, sendable: true })
}

/// JPEG: a marker walk. Only the SOF markers carry the size, and they are not
/// at a fixed offset, so the segment lengths have to be followed.
///
/// SOF4 (`C4`), SOF8 (`C8`) and SOF12 (`CC`) are excluded ON PURPOSE — they are
/// Huffman/arithmetic tables and extensions that happen to sit in the same
/// numeric range, not frame headers.
fn jpeg(b: &[u8]) -> Option<Info> {
    if b.len() < 4 || b[0] != 0xFF || b[1] != 0xD8 {
        return None;
    }
    let mut i = 2usize;
    while i + 9 < b.len() {
        if b[i] != 0xFF {
            i += 1;
            continue;
        }
        let marker = b[i + 1];
        // Standalone markers carry no length to skip.
        if marker == 0xD8 || marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
            i += 2;
            continue;
        }
        let len = u16::from_be_bytes([b[i + 2], b[i + 3]]) as usize;
        let is_sof = (0xC0..=0xCF).contains(&marker) && !matches!(marker, 0xC4 | 0xC8 | 0xCC);
        if is_sof {
            let h = u16::from_be_bytes([b[i + 5], b[i + 6]]) as u32;
            let w = u16::from_be_bytes([b[i + 7], b[i + 8]]) as u32;
            return Some(Info { width: w, height: h, sendable: true });
        }
        i += 2 + len.max(2);
    }
    None
}

/// BMP: a `BM` signature, then a 40-byte info header with signed dimensions —
/// the height is negative for a top-down bitmap, hence the `unsigned_abs`.
fn bmp(b: &[u8]) -> Option<Info> {
    if b.len() < 26 || !b.starts_with(b"BM") {
        return None;
    }
    let w = le32(&b[18..22]) as i32;
    let h = le32(&b[22..26]) as i32;
    Some(Info { width: w.unsigned_abs(), height: h.unsigned_abs(), sendable: false })
}

/// WEBP: `RIFF….WEBP`, then one of three chunk layouts. Only the simple
/// lossy (`VP8 `) and lossless (`VP8L`) forms are read; an extended `VP8X`
/// file reports its canvas size, which is the one the header states outright.
fn webp(b: &[u8]) -> Option<Info> {
    if b.len() < 30 || !b.starts_with(b"RIFF") || &b[8..12] != b"WEBP" {
        return None;
    }
    let (w, h) = match &b[12..16] {
        b"VP8X" => {
            let w = 1 + (b[24] as u32 | (b[25] as u32) << 8 | (b[26] as u32) << 16);
            let h = 1 + (b[27] as u32 | (b[28] as u32) << 8 | (b[29] as u32) << 16);
            (w, h)
        }
        b"VP8L" => {
            let bits = le32(&b[21..25]);
            (1 + (bits & 0x3FFF), 1 + ((bits >> 14) & 0x3FFF))
        }
        b"VP8 " => {
            let w = u16::from_le_bytes([b[26], b[27]]) as u32 & 0x3FFF;
            let h = u16::from_le_bytes([b[28], b[29]]) as u32 & 0x3FFF;
            (w, h)
        }
        _ => return None,
    };
    Some(Info { width: w, height: h, sendable: false })
}

// ---------------------------------------------------------------- terminals

/// How this terminal can be asked to draw pixels, if at all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protocol {
    /// Kitty's graphics protocol — kitty, Ghostty, WezTerm, Konsole.
    Kitty,
    /// iTerm2's inline-image escape — iTerm2, WezTerm, VSCode's terminal.
    Iterm2,
    /// Nothing. The placeholder is all there is, and it is drawn either way.
    None,
}

/// Read the protocol out of the environment.
///
/// Env vars rather than a capability QUERY on purpose: a query writes to the
/// terminal and waits for an answer, and a terminal that does not recognise it
/// leaves the reply in the input stream to be typed into the buffer. That is a
/// bad trade for a feature whose fallback is a perfectly good placeholder.
pub fn detect() -> Protocol {
    let var = |k: &str| std::env::var(k).unwrap_or_default();
    let term = var("TERM");
    let program = var("TERM_PROGRAM");

    // An explicit override wins: the env is a guess, and a reader who knows
    // better should be able to say so.
    match var("SHOIN_IMAGE_PROTOCOL").to_ascii_lowercase().as_str() {
        "kitty" => return Protocol::Kitty,
        "iterm" | "iterm2" => return Protocol::Iterm2,
        "none" | "off" => return Protocol::None,
        _ => {}
    }
    // Multiplexers pass none of this through reliably, and a half-drawn image
    // inside a pane is worse than a placeholder.
    if !var("TMUX").is_empty() || term.starts_with("screen") {
        return Protocol::None;
    }
    if !var("KITTY_WINDOW_ID").is_empty() || term.contains("kitty") || term.contains("ghostty") {
        return Protocol::Kitty;
    }
    if program == "WezTerm" || program == "iTerm.app" || program == "vscode" {
        return Protocol::Iterm2;
    }
    Protocol::None
}

// ------------------------------------------------------------------ sizing

/// How many cells a picture should occupy, fitted into `max_cols` × `max_rows`
/// with its aspect ratio kept.
///
/// A terminal cell is roughly twice as tall as it is wide, so the height in
/// ROWS is half what the pixel ratio would suggest. `CELL_ASPECT` is that
/// factor, and it is the one number here that is a guess — terminals do not
/// agree, and none of them will say.
pub const CELL_ASPECT: f32 = 2.1;

pub fn fit(info: Info, max_cols: u16, max_rows: u16) -> (u16, u16) {
    if info.width == 0 || info.height == 0 || max_cols == 0 || max_rows == 0 {
        return (0, 0);
    }
    let ratio = info.height as f32 / info.width as f32;
    let cols = max_cols;
    let rows = ((cols as f32 * ratio) / CELL_ASPECT).round().max(1.0) as u16;
    if rows <= max_rows {
        return (cols, rows);
    }
    // Too tall for the space: pin the height instead and take the width that
    // keeps the shape.
    let rows = max_rows;
    let cols = ((rows as f32 * CELL_ASPECT) / ratio).round().max(1.0) as u16;
    (cols.min(max_cols), rows)
}

#[cfg(test)]
thread_local! {
    pub(crate) static MERMAID_FITS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Fit renderer PNG bytes to a terminal box. Reject very large pixel buffers
/// and scaling that would make labels too small to read.
pub(crate) fn mermaid_picture(
    bytes: Arc<[u8]>,
    max_cols: u16,
    max_rows: u16,
) -> Option<crate::transclude::preview::Picture> {
    #[cfg(test)]
    MERMAID_FITS.set(MERMAID_FITS.get() + 1);

    const MAX_DIMENSION: u32 = 4096;
    const MAX_PIXELS: u64 = 8 * 1024 * 1024;
    const PIXELS_PER_COL: u32 = 8;

    let info = png(&bytes)?;
    if bytes.len() < 33
        || be32(&bytes[8..12]) != 13
        || info.width > MAX_DIMENSION
        || info.height > MAX_DIMENSION
        || u64::from(info.width) * u64::from(info.height) > MAX_PIXELS
    {
        return None;
    }
    let natural_cols = info.width.div_ceil(PIXELS_PER_COL) as u16;
    let (cols, rows) = fit(info, max_cols.min(natural_cols), max_rows);
    if cols < 4 || cols < natural_cols.div_ceil(3) || rows == 0 {
        return None;
    }
    let id = kitty_id(&bytes);
    Some(crate::transclude::preview::Picture { cols, rows, payload: bytes, id })
}

// ------------------------------------------------------------------ base64

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Standard base64 with padding. Both protocols want the file's bytes this
/// way, and a dependency for twenty lines would be a poor trade.
pub fn base64(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { B64[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { B64[n as usize & 63] as char } else { '=' });
    }
    out
}

// --------------------------------------------------------------- sequences

/// The escape sequence that draws `bytes` in a `cols` × `rows` box at the
/// cursor's current position. Empty when the terminal cannot draw pixels.
///
/// Neither sequence moves the cursor afterwards in a way worth relying on, so
/// the caller positions the cursor before every image and again after.
pub fn draw(protocol: Protocol, bytes: &[u8], cols: u16, rows: u16) -> String {
    if cols == 0 || rows == 0 {
        return String::new();
    }
    let data = base64(bytes);
    match protocol {
        Protocol::None => String::new(),
        // OSC 1337. `inline=1` says draw it here rather than downloading it;
        // the cell sizes carry the units, which is why they are not bare
        // numbers.
        Protocol::Iterm2 => format!(
            "\x1b]1337;File=inline=1;width={cols};height={rows};preserveAspectRatio=1:{data}\x07"
        ),
        // APC _G. `a=T` transmits AND displays, `f=100` says the payload is a
        // whole image file rather than raw pixels, `c`/`r` are the cell box,
        // and `C=1` tells kitty NOT to move the cursor afterwards — without it
        // the caret ends up under the picture and the next frame draws from
        // there. The payload is chunked at 4096 base64 bytes, with `m=1` on
        // every chunk but the last — kitty's own limit, not ours.
        //
        // `f=100` is PNG and only PNG: the protocol's file formats are raw
        // RGB, RGBA and PNG. A JPEG or GIF sent under it would be a PNG that
        // fails to decode, so it is not sent; its box and caption remain.
        Protocol::Kitty if png(bytes).is_none() => String::new(),
        Protocol::Kitty => {
            let mut out = String::new();
            let chunks: Vec<&str> = data.as_bytes().chunks(4096).map(|c| std::str::from_utf8(c).unwrap_or("")).collect();
            let last = chunks.len().saturating_sub(1);
            for (i, chunk) in chunks.iter().enumerate() {
                let more = u8::from(i != last);
                if i == 0 {
                    out.push_str(&format!("\x1b_Ga=T,f=100,C=1,c={cols},r={rows},m={more};{chunk}\x1b\\"));
                } else {
                    out.push_str(&format!("\x1b_Gm={more};{chunk}\x1b\\"));
                }
            }
            out
        }
    }
}

// ------------------------------------------------------- kitty, by id
//
// The editor does not use `draw` for kitty. It sends each picture once, under
// an id, and then only PLACES it — so a picture that scrolls a row, and shows
// one row more or less of itself, costs a few dozen bytes instead of the file.
// Every command carries `q=2`: a command with an id gets an answer by default,
// and that answer arrives as INPUT, where it would be typed into the note.

/// The id a picture is sent under: its bytes, hashed (FNV-1a). The same file
/// embedded twice is sent once, and a file that changes on disk gets a new id,
/// so a stale picture can never be placed for a fresh one. Never 0, which the
/// protocol reads as "no id".
pub fn kitty_id(bytes: &[u8]) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for &b in bytes {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h.max(1)
}

/// Send `bytes` under `id` without showing them (`a=t`). Empty for anything
/// but a PNG, as in `draw`.
pub fn kitty_send(id: u32, bytes: &[u8]) -> String {
    if png(bytes).is_none() {
        return String::new();
    }
    let data = base64(bytes);
    let mut out = String::new();
    let chunks: Vec<&str> = data.as_bytes().chunks(4096).map(|c| std::str::from_utf8(c).unwrap_or("")).collect();
    let last = chunks.len().saturating_sub(1);
    for (i, chunk) in chunks.iter().enumerate() {
        let more = u8::from(i != last);
        if i == 0 {
            out.push_str(&format!("\x1b_Ga=t,f=100,i={id},q=2,m={more};{chunk}\x1b\\"));
        } else {
            out.push_str(&format!("\x1b_Gm={more};{chunk}\x1b\\"));
        }
    }
    out
}

/// A part of a picture, in its own pixels: `x`, `y` the top-left corner, `w`
/// by `h` the size. What kitty's put command takes as its source rectangle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Crop {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// The part of a `width` × `height` picture that shows when its box of `rows`
/// rows has only `shown` rows on screen, starting `skip` rows down.
///
/// The picture is stretched over the whole box, so each row holds
/// `height / rows` of its pixel rows, fractions and all; each edge is rounded
/// to the nearest pixel row. The full width always shows: a picture cut off at
/// the side is not drawn at all.
pub fn crop(width: u32, height: u32, rows: u16, skip: u16, shown: u16) -> Crop {
    if rows == 0 || height == 0 {
        return Crop { x: 0, y: 0, w: width, h: height };
    }
    let edge = |r: u16| ((r.min(rows) as u64 * height as u64 + rows as u64 / 2) / rows as u64) as u32;
    let y = edge(skip).min(height - 1);
    let end = edge(skip.saturating_add(shown)).clamp(y + 1, height);
    Crop { x: 0, y, w: width, h: end - y }
}

/// Show picture `id` at the cursor in a `cols` × `rows` box, the whole of it
/// or only `crop` of it (`a=p`). `C=1` keeps the cursor where it is, as in
/// `draw`.
pub fn kitty_put(id: u32, cols: u16, rows: u16, crop: Option<Crop>) -> String {
    if cols == 0 || rows == 0 {
        return String::new();
    }
    let src = crop
        .map(|c| format!(",x={},y={},w={},h={}", c.x, c.y, c.w, c.h))
        .unwrap_or_default();
    format!("\x1b_Ga=p,i={id},q=2,C=1,c={cols},r={rows}{src}\x1b\\")
}

/// Drop picture `id`'s pixels from the terminal's memory, and any place it is
/// shown (`d=I`: the capital frees the data too).
pub fn kitty_forget(id: u32) -> String {
    format!("\x1b_Ga=d,d=I,i={id},q=2\x1b\\")
}

/// Take every picture off the screen, but keep their pixels (`d=a`, lower
/// case), so each can be placed again without being sent again. Kitty
/// pictures are objects that outlive the cells they were drawn over, so a
/// scroll would otherwise leave them hanging; iTerm2 pictures are cell
/// contents, which `App::unpaint_moved_pictures` takes care of.
pub fn unplace(protocol: Protocol) -> String {
    match protocol {
        Protocol::Kitty => "\x1b_Ga=d,d=a,q=2\x1b\\".to_string(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A real 1×1 PNG, byte for byte — the smallest honest fixture there is.
    const PNG_1X1: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89,
    ];

    #[test]
    fn png_dimensions_come_from_the_header() {
        assert_eq!(probe(PNG_1X1), Some(Info { width: 1, height: 1, sendable: true }));

        // A wider one, built by patching IHDR — the point is the offsets.
        let mut wide = PNG_1X1.to_vec();
        wide[16..20].copy_from_slice(&800u32.to_be_bytes());
        wide[20..24].copy_from_slice(&600u32.to_be_bytes());
        assert_eq!(probe(&wide), Some(Info { width: 800, height: 600, sendable: true }));
    }

    #[test]
    fn mermaid_picture_checks_payload_and_legibility() {
        let mut bytes = PNG_1X1.to_vec();
        bytes[16..20].copy_from_slice(&400u32.to_be_bytes());
        bytes[20..24].copy_from_slice(&100u32.to_be_bytes());
        let bytes: Arc<[u8]> = bytes.into();
        for (limit, expected) in [
            ((30, 20), (30, 4)), // width
            ((80, 3), (25, 3)),  // height
            ((80, 30), (50, 6)), // natural size
            ((17, 30), (17, 2)), // one-third floor
        ] {
            let picture = mermaid_picture(bytes.clone(), limit.0, limit.1).unwrap();
            assert_eq!((picture.cols, picture.rows), expected);
            assert!(Arc::ptr_eq(&picture.payload, &bytes));
        }
        assert!(mermaid_picture(bytes.clone(), 16, 30).is_none());
        assert!(mermaid_picture(bytes, 80, 0).is_none());
        assert!(mermaid_picture(b"GIF89a\x20\x00\x10\x00".as_slice().into(), 50, 20).is_none());
    }

    #[test]
    fn the_other_formats_measure_too() {
        let mut gif = b"GIF89a".to_vec();
        gif.extend_from_slice(&[0x20, 0x00, 0x10, 0x00]); // 32 x 16
        assert_eq!(probe(&gif).map(|i| (i.width, i.height)), Some((32, 16)));

        // JPEG: SOI, an APP0 segment to walk PAST, then SOF0 with the size.
        let jpg = [
            0xFF, 0xD8, // SOI
            0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00, // APP0, length 4
            0xFF, 0xC0, 0x00, 0x11, 0x08, 0x01, 0x2C, 0x02, 0x58, // SOF0: 300 x 600
            0x00, 0x00,
        ];
        assert_eq!(probe(&jpg).map(|i| (i.width, i.height)), Some((600, 300)));

        // A BMP measures but must not be sent as pixels.
        let mut bmp = b"BM".to_vec();
        bmp.extend_from_slice(&[0u8; 16]);
        bmp.extend_from_slice(&64u32.to_le_bytes());
        bmp.extend_from_slice(&(-32i32).to_le_bytes()); // top-down
        let info = probe(&bmp).unwrap();
        assert_eq!((info.width, info.height), (64, 32));
        assert!(!info.sendable, "no protocol takes a BMP verbatim");
    }

    #[test]
    fn garbage_is_not_an_image() {
        assert_eq!(probe(b""), None);
        assert_eq!(probe(b"# a markdown file\n"), None);
        assert_eq!(probe(&[0xFF, 0xD8]), None, "a JPEG that stops before its header");
    }

    /// A truncated file must not panic — the header walk is the one place
    /// where a hostile file meets fixed offsets.
    #[test]
    fn every_truncation_of_a_header_is_survivable() {
        for n in 0..PNG_1X1.len() {
            let _ = probe(&PNG_1X1[..n]);
        }
        let jpg = [0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x11, 0x08, 0x01, 0x2C, 0x02, 0x58];
        for n in 0..jpg.len() {
            let _ = probe(&jpg[..n]);
        }
    }

    #[test]
    fn fitting_keeps_the_shape_and_the_bounds() {
        let wide = Info { width: 800, height: 400, sendable: true };
        let (cols, rows) = fit(wide, 60, 40);
        assert_eq!(cols, 60, "a picture takes the width it is given");
        assert_eq!(rows, 14, "…and half the pixel ratio, because cells are tall");

        // Tall enough to hit the row ceiling: the WIDTH gives way instead.
        let tall = Info { width: 100, height: 1000, sendable: true };
        let (cols, rows) = fit(tall, 60, 20);
        assert_eq!(rows, 20);
        assert!(cols < 60, "narrowed to keep the shape, got {cols}");

        assert_eq!(fit(Info { width: 0, height: 0, sendable: true }, 60, 20), (0, 0));
    }

    #[test]
    fn base64_matches_the_standard() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foob"), "Zm9vYg==");
        assert_eq!(base64(b"fooba"), "Zm9vYmE=");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64(&[0xFF, 0xFE, 0xFD]), "//79", "the top of the alphabet");
    }

    #[test]
    fn the_sequences_say_what_the_protocols_expect() {
        let iterm = draw(Protocol::Iterm2, b"foo", 10, 5);
        assert!(iterm.starts_with("\x1b]1337;File=inline=1;"));
        assert!(iterm.contains("width=10;height=5"));
        assert!(iterm.ends_with('\x07'));
        assert!(iterm.contains("Zm9v"), "the payload is base64");

        let kitty = draw(Protocol::Kitty, PNG_1X1, 10, 5);
        assert!(kitty.starts_with("\x1b_Ga=T,f=100,C=1,c=10,r=5,m=0;"));
        assert!(kitty.contains("C=1"), "the cursor must stay where the editor put it");
        assert!(kitty.ends_with("\x1b\\"));

        assert_eq!(draw(Protocol::None, b"foo", 10, 5), "", "no protocol, no bytes");
        assert_eq!(draw(Protocol::Kitty, b"foo", 0, 5), "", "and nothing for an empty box");
    }

    /// Kitty's `f=100` is PNG only, so a JPEG or GIF is not sent there (the
    /// box and caption still show); iTerm2 still gets them verbatim.
    #[test]
    fn kitty_is_sent_png_only() {
        let jpg = [0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x11, 0x08, 0x01, 0x2C, 0x02, 0x58, 0x00, 0x00];
        let mut gif = b"GIF89a".to_vec();
        gif.extend_from_slice(&[0x20, 0x00, 0x10, 0x00]);
        for bytes in [&jpg[..], &gif[..]] {
            assert!(probe(bytes).unwrap().sendable, "still sendable: iTerm2 takes it");
            assert_eq!(draw(Protocol::Kitty, bytes, 10, 5), "");
            let iterm = draw(Protocol::Iterm2, bytes, 10, 5);
            assert_eq!(
                iterm,
                format!("\x1b]1337;File=inline=1;width=10;height=5;preserveAspectRatio=1:{}\x07", base64(bytes))
            );
        }
        assert!(!draw(Protocol::Kitty, PNG_1X1, 10, 5).is_empty());
    }

    /// Kitty caps a chunk at 4096 base64 bytes, and every chunk but the last
    /// has to say more is coming.
    #[test]
    fn a_big_image_is_chunked_for_kitty() {
        let mut big = PNG_1X1.to_vec();
        big.resize(9000, 0); // 12000 base64 bytes → three chunks
        let seq = draw(Protocol::Kitty, &big, 10, 5);
        assert_eq!(seq.matches("\x1b_G").count(), 3, "three chunks");
        assert_eq!(seq.matches("m=1").count(), 2, "the first two say 'more'");
        assert!(seq.ends_with("m=0;\x1b\\") || seq.contains("m=0;"), "the last says 'done'");
    }

    /// The rows of a box that show, as the picture's own pixel rows: each box
    /// row holds `height / rows` of them, and each edge rounds to the nearest.
    #[test]
    fn the_source_rectangle_is_the_rows_that_show() {
        let c = |x, y, w, h| Crop { x, y, w, h };
        // 600 px over 20 rows: 30 a row, no rounding.
        assert_eq!(crop(800, 600, 20, 5, 15), c(0, 150, 800, 450), "cut off at the top");
        assert_eq!(crop(800, 600, 20, 0, 7), c(0, 0, 800, 210), "cut off at the bottom");
        assert_eq!(crop(800, 600, 20, 3, 10), c(0, 90, 800, 300), "both: taller than the screen");
        assert_eq!(crop(800, 600, 20, 0, 20), c(0, 0, 800, 600), "all of it");
        // 1000 px over 7 rows: 142.86 a row, so the edges round.
        assert_eq!(crop(500, 1000, 7, 2, 5), c(0, 286, 500, 714), "top: 285.7 rounds up");
        assert_eq!(crop(500, 1000, 7, 0, 3), c(0, 0, 500, 429), "bottom: 428.6 rounds up");
        assert_eq!(crop(500, 1000, 7, 2, 3), c(0, 286, 500, 428), "both");
        // 50 px over 9 rows: 5.56 a row.
        assert_eq!(crop(120, 50, 9, 8, 1), c(0, 44, 120, 6), "the last row alone");
        // Fewer pixel rows than box rows: never an empty rectangle.
        assert_eq!(crop(4, 1, 3, 0, 1), c(0, 0, 4, 1));
        assert_eq!(crop(4, 1, 3, 2, 1), c(0, 0, 4, 1));
    }

    /// The editor sends a kitty picture once under its id, then places it,
    /// whole or cut, as often as it moves.
    #[test]
    fn kitty_pictures_are_sent_once_and_placed_by_id() {
        let send = kitty_send(7, PNG_1X1);
        assert_eq!(send, format!("\x1b_Ga=t,f=100,i=7,q=2,m=0;{}\x1b\\", base64(PNG_1X1)));
        assert_eq!(kitty_send(7, b"GIF89a\x20\x00\x10\x00"), "", "PNG only, as in `draw`");

        assert_eq!(kitty_put(7, 42, 20, None), "\x1b_Ga=p,i=7,q=2,C=1,c=42,r=20\x1b\\");
        let cut = kitty_put(7, 42, 15, Some(crop(800, 600, 20, 5, 15)));
        assert_eq!(cut, "\x1b_Ga=p,i=7,q=2,C=1,c=42,r=15,x=0,y=150,w=800,h=450\x1b\\");
        assert_eq!(kitty_put(7, 42, 0, None), "", "nothing for no rows");

        assert_eq!(kitty_forget(7), "\x1b_Ga=d,d=I,i=7,q=2\x1b\\");
        assert_eq!(unplace(Protocol::Kitty), "\x1b_Ga=d,d=a,q=2\x1b\\", "lower case: pixels kept");
        assert_eq!(unplace(Protocol::Iterm2), "");
    }

    #[test]
    fn a_kitty_id_follows_the_bytes() {
        assert_ne!(kitty_id(b""), 0, "0 means no id to kitty");
    }

    #[test]
    fn only_image_extensions_are_worth_opening() {
        assert!(looks_like_image(Path::new("a/b/photo.PNG")), "case does not matter");
        assert!(looks_like_image(Path::new("x.jpeg")));
        assert!(!looks_like_image(Path::new("notes.md")));
        assert!(!looks_like_image(Path::new("noext")));
    }
}
