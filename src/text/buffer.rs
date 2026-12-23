//! The document.
//!
//! Rope-backed, char-indexed. Line endings are detected on load, normalized to
//! `\n` in the rope, and reapplied on save — the file round-trips byte for byte
//! unless the user actually edited it.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::Result;
use ropey::Rope;

use super::cursor::Cursor;
use super::history::History;
use crate::fs::{open, ops};
use crate::fs::save::{self, SavePolicy, SaveOptions};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LineEnding {
    Lf,
    Crlf,
}

/// Which styling ruleset applies. Decided from the file extension on open.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Syntax {
    /// Full Markdown: `.md`, `.markdown`
    Markdown,
    /// Reduced ruleset — no wiki links, no tags: `.txt`
    PlainProse,
    /// LaTeX source: `.tex`. No Markdown at all — no Markdown block
    /// structure, no concealment but its math, no writer verbs — and its own
    /// highlighter ([`crate::render::tex`]). See `local/tex-spec.md`.
    Tex,
    /// No styling at all.
    None,
}

impl Syntax {
    /// Whether math is drawn in this kind of file when `layout.conceal` is
    /// on: Markdown's `$…$` and `$$` blocks, TeX's math (`local/tex-spec.md`,
    /// rule 6). In TeX math is all that conceals.
    pub fn draws_math(self) -> bool {
        matches!(self, Syntax::Markdown | Syntax::Tex)
    }
}

pub struct Buffer {
    pub rope: Rope,
    pub cursor: Cursor,
    pub history: History,

    pub path: Option<PathBuf>,
    pub syntax: Syntax,
    pub line_ending: LineEnding,

    /// Whether the file on disk ended with a newline: Neovim's 'eol'. The
    /// text holds its lines, the last one with its newline as every other
    /// (a file without one gets it on load, [`open::decode`]), and this is
    /// what decides, under `final_newline = "preserve"`, whether the bytes a
    /// save writes end in one. A save never edits the text for it, so a new
    /// empty last line stays a line whatever is written.
    pub final_newline: bool,

    /// mtime at open/save. Compared before writing to catch external edits.
    pub disk_mtime: Option<SystemTime>,

    /// Opened on a file that did not exist yet, and not saved or reloaded
    /// since: something that appears at the path before the first save was
    /// made by somebody else (another buffer through a link, another
    /// program), and the save is refused without `!`. vim's W13.
    pub was_missing: bool,

    /// Autosave has named this buffer's "created after you opened it"
    /// refusal and stays quiet about it from then on. Cleared by autosave
    /// once the file is gone again or `was_missing` is (`:w!`, a reload),
    /// so a new occurrence is reported. `:w` reports it every time.
    pub created_reported: bool,

    /// Unsaved changes present. Derived from `saved_revision`, never set
    /// directly, so undoing back to the last saved state clears it.
    pub modified: bool,

    /// The history position the file on disk holds. Compared with
    /// `history.state()`, so undoing back to it clears `modified` again.
    pub saved_state: u64,

    /// Bumped on every mutation. All render caches key off this.
    pub revision: u64,

    /// The last word count taken, the revision it was taken at, and the text
    /// it counted.
    ///
    /// `[status] show` lists `words` by DEFAULT, and the status line is drawn
    /// every frame — so without this, moving the cursor one line re-counted
    /// every word in the document. A cell rather than a field set by the
    /// edit primitives, because counting is worth doing lazily: a session that
    /// never shows the segment never pays for it at all. The text is kept so
    /// the next count reads only the lines that changed: re-reading the whole
    /// rope was ~10 ms a keystroke at 4.5 MB.
    words: std::cell::RefCell<Option<WordMemo>>,

    /// Lowest line touched since a consumer last cleared it — the seam that
    /// lets `BlockCache::invalidate_from` rescan from the edit instead of
    /// rebuilding the document. `None` means "nothing since the last take";
    /// after an undo/redo or a multi-part edit it holds the MINIMUM line, so a
    /// single rescan from there covers every change.
    pub dirty_line: Option<usize>,

    /// How far the file goes on below the LAST line touched since the same
    /// take (the highest-numbered one), in lines. An edit that keeps the line count (swapping two
    /// blocks, indenting) can change lines well below `dirty_line`, and a
    /// rescan that stopped as soon as its state matched again would miss
    /// them. Counted from the END because an edit above a line does not move
    /// it relative to the end, so later edits need no bookkeeping, and the
    /// rope's own line metric (`\n` only, as everywhere else) is the only
    /// one used. Read through `take_dirty`.
    pub(crate) dirty_tail: Option<usize>,

    /// The file changed on disk while this buffer had unsaved work.
    ///
    /// Only ever true for a MODIFIED buffer: a clean one is reloaded the moment
    /// the change is noticed, so there is no lasting state to hold. It is
    /// therefore not "is the buffer stale" but "the two diverged and only you
    /// can say which wins" — `:w!` keeps yours, `:revert!` takes theirs.
    pub conflict: bool,

    /// The file's mtime when an automatic reload last FAILED (not UTF-8,
    /// unreadable). `App::check_disk` reports a failure once per mtime: the
    /// poll keeps retrying, so a fixed file still reloads on its own, but the
    /// same broken file is not announced again every second.
    pub reload_failed: Option<SystemTime>,

    /// Char ranges that refuse edits. Always EMPTY, and deliberately kept.
    ///
    /// It was built for transclusion, which then did not need it: an embed
    /// occupies exactly one rope line and the active line always renders raw,
    /// so the cursor can never be inside expanded content and there is nothing
    /// to protect (`transclude/preview.rs`). It stays because it
    /// costs one branch in `edit.rs` and is the escape hatch if embeds ever
    /// become editable — auditing every mutation site later would not be.
    pub readonly_ranges: Vec<std::ops::Range<usize>>,

    /// Revisions spent by saves that trimmed the text, not yet claimed by the
    /// app. A save's own edit is not the reader's command: the app takes this
    /// to keep it out of `.` and the "did this command edit" checks.
    pub save_revisions: u64,

    /// The whole buffer refuses edits: read-only mode (`shoin -R`, `:view`).
    /// The app refuses editing commands before they get here, with a message;
    /// this is the guarantee underneath, for any path that does not.
    pub read_only: bool,
}

impl Buffer {
    pub fn empty() -> Self {
        Buffer {
            rope: Rope::new(),
            cursor: Cursor::default(),
            history: History::default(),
            path: None,
            syntax: Syntax::Markdown,
            line_ending: LineEnding::Lf,
            final_newline: true,
            disk_mtime: None,
            modified: false,
            saved_state: 0,
            revision: 0,
            dirty_line: None,
            dirty_tail: None,
            conflict: false,
            reload_failed: None,
            readonly_ranges: Vec::new(),
            save_revisions: 0,
            read_only: false,
            words: std::cell::RefCell::new(None),
            was_missing: false,
            created_reported: false,
        }
    }

    /// Opened on a missing file, not saved or reloaded since, and something
    /// is at the path now: what a save refuses as created after opening it.
    /// `exists` follows links, as the save does.
    pub fn created_since_open(&self) -> bool {
        self.was_missing && self.path.as_deref().is_some_and(Path::exists)
    }

    /// UTF-8 only. Invalid bytes are refused rather than lossily converted —
    /// we are about to let the user overwrite this file.
    ///
    /// A path that does not exist is not an error: it opens an empty buffer
    /// that will create the file on first `:w`.
    pub fn open(path: PathBuf, plain_text_exts: &[String]) -> Result<Self> {
        if !path.exists() {
            let mut b = Buffer::empty();
            b.syntax = open::syntax_for(&path, plain_text_exts);
            b.path = Some(path);
            b.was_missing = true;
            return Ok(b);
        }
        let loaded = open::load(&path, plain_text_exts)?;
        let mtime = std::fs::metadata(&path).ok().and_then(|m| m.modified().ok());
        Ok(Buffer {
            rope: loaded.rope,
            cursor: Cursor::default(),
            history: History::default(),
            path: Some(path),
            syntax: loaded.syntax,
            line_ending: loaded.line_ending,
            final_newline: loaded.final_newline,
            disk_mtime: mtime,
            modified: false,
            saved_state: 0,
            revision: 0,
            dirty_line: None,
            dirty_tail: None,
            conflict: false,
            reload_failed: None,
            readonly_ranges: Vec::new(),
            save_revisions: 0,
            read_only: false,
            words: std::cell::RefCell::new(None),
            was_missing: false,
            created_reported: false,
        })
    }

    /// Text with no file behind it, read from stdin. It has no name, so `:w`
    /// asks for one, and it starts unmodified: the text still exists wherever
    /// it was piped from, so leaving without saving loses nothing, and `q`
    /// after reading should just quit. Always Markdown, since that is what
    /// gets piped into a Markdown editor.
    pub fn unnamed(bytes: Vec<u8>) -> Result<Self> {
        let loaded = open::decode(bytes, "stdin", Syntax::Markdown)?;
        let mut b = Buffer::empty();
        b.rope = loaded.rope;
        b.line_ending = loaded.line_ending;
        b.final_newline = loaded.final_newline;
        Ok(b)
    }

    /// Atomic: temp file in the same directory, fsync, rename.
    ///
    /// `force` is `:w!` — write even though the file changed underneath us.
    pub fn save(&mut self, policy: SavePolicy, force: bool) -> Result<()> {
        let path = match &self.path {
            Some(p) => p.clone(),
            None => anyhow::bail!("no filename — use :w <path>"),
        };
        self.write_to(&path, policy, force)
    }

    pub fn save_as(&mut self, path: PathBuf, policy: SavePolicy, force: bool) -> Result<()> {
        self.write_to(&path, policy, force)?;
        self.path = Some(path);
        Ok(())
    }

    fn write_to(&mut self, path: &Path, policy: SavePolicy, force: bool) -> Result<()> {
        // Refuse to clobber a file something else has written since we read it.
        // Only meaningful when this IS the file we read: `:w other.md` records
        // an mtime for a different path, and comparing the two would refuse a
        // perfectly ordinary write.
        let same_file = self.writes_own_file(path);
        // An atomic rename can replace a read-only file in a writable directory.
        if !force && same_file && save::read_only(path)? {
            anyhow::bail!("{} is read-only", name_of(path));
        }
        if !force && same_file && save::changed_externally(path, self.disk_mtime) {
            anyhow::bail!("{} changed on disk — :w! to overwrite", name_of(path));
        }
        // Nor one that was missing when this buffer opened it and is there
        // now: `exists` follows links, as the save does, so a file made at
        // the far end of a link counts too. With no mtime of ours, the check
        // above cannot see it.
        if !force && same_file && self.was_missing && path.exists() {
            anyhow::bail!("{} was created after you opened it — :w! to overwrite", name_of(path));
        }
        // Nor one that is not ours at all: `:w notes.md` over an existing
        // notes.md would destroy it. vim's E13, and `:w!` the same way past.
        if !force && !same_file {
            refuse_taken(path)?;
        }
        let opts = self.save_options(path, policy, force);
        let mut out = save::outgoing(self.rope.to_string(), &opts);
        // A buffer that refuses the edits (read-only mode, `:view`) is written
        // untrimmed: a file it cannot follow would leave the two apart with
        // nothing marked modified. Its final newline follows the policy, as
        // that is no edit.
        if !out.cuts.iter().all(|r| self.is_editable(r)) {
            let untrimmed = SaveOptions { trim_trailing_whitespace: false, ..opts };
            out = save::outgoing(self.rope.to_string(), &untrimmed);
        }
        let mtime = save::write_text(path, &out.text, &opts)?;
        self.disk_mtime = Some(mtime);
        self.was_missing = false;
        // The write settled whichever divergence there was: this text IS the
        // file now. `:w!` is how a reader says "keep mine", so the marker has
        // to come down here rather than needing its own command.
        self.conflict = false;

        // The final newline the bytes got or lost is no edit: the buffer's
        // lines are the same either way, as Neovim's are under 'eol'.
        let edited = !out.cuts.is_empty();
        if edited && self.history.can_redo_a_change() {
            // Taking the edits would be a new change, and a new change drops
            // the redo stack: a reader who undid to an older version and saved
            // it would lose the newer one. So the buffer stays as it is, and
            // says it differs from the file, which no history position holds.
            // A redo of steps that changed nothing loses nothing.
            self.history.split();
            self.saved_state = u64::MAX;
            self.modified = true;
            return Ok(());
        }
        self.take_save_edits(&out, policy.insert_mode);
        // Close any in-flight step first, so what was written corresponds to a
        // sealed position and the next keystroke starts a new one.
        self.history.split();
        self.saved_state = self.history.state();
        self.modified = false;
        Ok(())
    }

    /// Bring the text to what a save just wrote (`trim_on_save`), as ONE
    /// undo step, so the buffer and the file agree and `u` gives the trimmed
    /// spaces back. The edits are the ones `save::outgoing` made, replayed
    /// exactly. The final newline is not among them: the text keeps its
    /// lines, and the flag and the policy say what the bytes end with.
    fn take_save_edits(&mut self, out: &save::Outgoing, insert_mode: bool) {
        if out.cuts.is_empty() {
            return;
        }
        let before = self.revision;
        // An autosave can land mid-insert, inside the group the entering
        // command opened; that group has to be open again afterwards, or each
        // key typed after it becomes its own undo step.
        let grouped = self.history.is_grouping();
        self.history.begin_group(Some(self.cursor));
        // Positions in the text as it was; last first, so none moves another.
        for r in &out.cuts {
            self.delete_chars(r.start, r.end);
        }
        self.history.end_group();
        if grouped {
            self.history.begin_group(None);
        }
        self.save_revisions += self.revision - before;

        // A trim can take the cursor's column, and a line of spaces at the
        // very end its line. Insert mode may sit just past the end; Normal not.
        let last = match insert_mode {
            true => self.rope.len_lines() - 1,
            false => self.last_line(),
        };
        self.cursor.line = self.cursor.line.min(last);
        let len = self.line_len(self.cursor.line);
        let max = if insert_mode || len == 0 { len } else { len - 1 };
        self.cursor.col = self.cursor.col.min(max);
    }

    /// How this buffer's text goes to `path` under `policy`.
    fn save_options(&self, path: &Path, policy: SavePolicy, force: bool) -> SaveOptions {
        // Mid-insert, the cursor in or after its line's trailing spaces is
        // typing there: trimming them would eat the space before the next
        // word. Anywhere else the line is trimmed like any other.
        let line = self.cursor.line;
        let body = self.line_text(line).trim_end().chars().count();
        let typing = policy.insert_mode && self.cursor.col >= body;
        SaveOptions {
            force,
            line_ending: self.line_ending,
            // An empty buffer has no line to terminate, even under `always`.
            final_newline: self.rope.len_chars() != 0 && policy.final_newline.resolve(self.final_newline),
            trim_trailing_whitespace: policy.trim_trailing_whitespace,
            // The destination decides, not the buffer's old name: `:saveas
            // notes.md` from a `.txt` gets Markdown's rules. Only `.md` and
            // `.markdown` are Markdown, whatever the plain-text list says.
            markdown: open::syntax_for(path, &[]) == Syntax::Markdown,
            keep_line: typing.then_some(line),
        }
    }

    /// `:w other.md` on a buffer that has a file: write the text there as a
    /// COPY, and change nothing about the buffer — its path, `modified`, the
    /// saved state and the mtime all still describe its own file, as vim's
    /// `:w {file}` leaves them. `:saveas` is the command that switches.
    ///
    /// An existing file is refused without `force`, as `write_to` refuses it.
    pub fn write_copy(&self, path: &Path, policy: SavePolicy, force: bool) -> Result<()> {
        if !force {
            refuse_taken(path)?;
        }
        // No line kept for the cursor: the buffer does not follow a copy.
        let opts = SaveOptions { keep_line: None, ..self.save_options(path, policy, force) };
        save::write_atomic(path, &self.rope, &opts)?;
        Ok(())
    }

    /// `:{range}w other.md`: lines `first..=last` written to `path` as a copy,
    /// as `write_copy` writes the whole text. Each line ends in a newline,
    /// except that a range ending on the last line follows the final-newline
    /// rule a whole save would.
    pub fn write_lines_copy(&self, path: &Path, first: usize, last: usize, policy: SavePolicy, force: bool) -> Result<()> {
        if !force {
            refuse_taken(path)?;
        }
        let start = self.rope.line_to_char(first);
        let end = self.rope.line_to_char((last + 1).min(self.rope.len_lines()));
        let part = ropey::Rope::from(self.rope.slice(start..end));
        let mut opts = SaveOptions { keep_line: None, ..self.save_options(path, policy, force) };
        if last < self.last_line() {
            opts.final_newline = true;
        }
        save::write_atomic(path, &part, &opts)?;
        Ok(())
    }

    /// Whether writing to `path` would write this buffer's own file: by any
    /// spelling, through a symlink, or through a hard link, which a save
    /// writes in place (`write_atomic`). `:{range}w!` must never.
    pub fn writes_own_file(&self, path: &Path) -> bool {
        self.path.as_deref().is_some_and(|ours| same_path(ours, path) || same_inode(ours, path))
    }

    /// Re-read the file from disk, replacing the buffer's text.
    ///
    /// `Ok(false)` means the file's mtime moved but its CONTENT did not — a
    /// `touch`, or a writer that rewrote identical bytes. The new mtime (and
    /// the file's line ending and final newline) are absorbed and the buffer
    /// marked clean, but the text is left, because throwing away the cursor
    /// to replace text with itself is a worse outcome than the stale mtime
    /// was.
    ///
    /// Two things make this safe to do behind the user's back (`App::check_disk`
    /// only ever calls it on a CLEAN buffer):
    ///
    /// - It reads through `fs::open::load`, the same function `Buffer::open`
    ///   uses. Line-ending detection, the `final_newline` flag and the syntax
    ///   choice therefore cannot drift from what opening the file would have
    ///   given — a second read path would drift, and this repo has that scar
    ///   already (preview and export once had two and the preview lied).
    /// - The replacement is ONE undo step, so `u` gives back the pre-reload
    ///   text and lands the cursor where the step began. That is what makes an
    ///   automatic reload reversible rather than merely fast.
    ///
    /// Afterwards the buffer matches disk, so it takes the same three lines a
    /// save does: seal the step, record it as the saved state, clear `modified`.
    /// Undoing the reload therefore marks the buffer modified again, which is
    /// correct — you are once more holding something the file does not have.
    pub fn reload(&mut self, plain_text_exts: &[String]) -> Result<bool> {
        let path = match &self.path {
            Some(p) => p.clone(),
            None => anyhow::bail!("no file to reload"),
        };
        let loaded = open::load(&path, plain_text_exts)?;
        let mtime = std::fs::metadata(&path).ok().and_then(|m| m.modified().ok());

        if loaded.rope == self.rope {
            // Same text, but perhaps not the same bytes: a tool that turned
            // LF into CRLF, or one that added or took the final newline,
            // leaves the rope identical, and keeping the old ending or flag
            // would turn it back on the next save. The buffer now holds what
            // the file does, so it is clean, as after a save: `:revert!` of
            // edits that came back to the file's lines ends modified.
            self.line_ending = loaded.line_ending;
            self.final_newline = loaded.final_newline;
            self.saved_state = self.history.state();
            self.modified = false;
            self.disk_mtime = mtime;
            self.was_missing = false;
            self.conflict = false;
            return Ok(false);
        }

        // Taking the file's text is not an edit by the reader, so read-only
        // mode (where watching a file is the point) must not refuse it. The
        // flag is lifted for this one replacement only. Anything else that
        // refuses leaves the text, and the old mtime, so the next check
        // tries again rather than reporting a reload that did not happen.
        let read_only = std::mem::replace(&mut self.read_only, false);
        let replaced = self.replace_all(&loaded.rope.to_string());
        self.read_only = read_only;
        if !replaced {
            anyhow::bail!("{} could not be reloaded — part of it refuses edits", name_of(&path));
        }

        self.line_ending = loaded.line_ending;
        self.final_newline = loaded.final_newline;
        self.syntax = loaded.syntax;
        self.disk_mtime = mtime;
        self.was_missing = false;
        self.saved_state = self.history.state();
        self.modified = false;
        self.conflict = false;
        Ok(true)
    }

    /// Replace the whole document, as ONE undo step.
    ///
    /// Shared by `reload` and the `:diff` merge because both replace everything
    /// and both must be a single `u` — two copies of this would be two chances
    /// for one of them to stop grouping, and the group is the whole reason an
    /// automatic reload is safe to do behind the reader's back.
    ///
    /// The cursor is left where it was; callers clamp (`App::sync_after_input`
    /// does it for every input path anyway), and the group records the
    /// pre-replacement cursor so undo lands where the reader was.
    ///
    /// Returns false, having changed nothing, when the buffer refuses edits
    /// (read-only mode or a read-only range), so no caller can report a
    /// replacement that did not happen.
    pub fn replace_all(&mut self, text: &str) -> bool {
        let len = self.rope.len_chars();
        if !self.is_editable(&(0..len)) {
            return false;
        }
        self.history.begin_group(Some(self.cursor));
        if len > 0 {
            self.delete_chars(0, len);
        }
        if !text.is_empty() {
            self.insert_exact(Cursor::new(0, 0), text);
        }
        self.history.end_group();
        true
    }

    /// Recompute `modified` from the revision the disk holds. Undoing back to
    /// the saved state marks the buffer clean again, exactly as vim does.
    pub fn sync_modified(&mut self) {
        self.modified = self.history.state() != self.saved_state;
    }

    /// Lines as ropey counts them, which is by `\n` alone: ropey is built
    /// without its `unicode_lines` feature, so `\r`, U+2028 and the other
    /// Unicode breaks are ordinary characters inside a line, as they are to
    /// `str::lines`, `line_text` and the renderer.
    pub fn line_count(&self) -> usize {
        self.rope.len_lines()
    }

    /// The last line the cursor can rest on outside Insert mode — vim's last
    /// line.
    ///
    /// Ropey counts the empty string after a trailing newline as a line of its
    /// own, so `line_count() - 1` is one past the end for any file ending in
    /// `\n`. That line is not part of the document: saving writes the same
    /// bytes whether or not it is there. Insert mode may still sit on it (an
    /// Enter at the end of the text lands there), so `line_count` keeps
    /// ropey's meaning and this is what motions and clamps use instead.
    pub fn last_line(&self) -> usize {
        let n = self.rope.len_lines();
        let len = self.rope.len_chars();
        if n > 1 && self.rope.char(len - 1) == '\n' {
            n - 2
        } else {
            n - 1
        }
    }

    /// Line content WITHOUT its trailing newline.
    ///
    /// The break is the `\n` alone. A `\r` before it is the line's own
    /// character: a CRLF file's breaks became `\n` when it was read
    /// (`fs::open::decode`), so one left over was a literal CR in the file
    /// (`abc\r` with no newline, or a CRLF line in a file of LF lines), and
    /// Neovim shows and edits it as one: `A` types after it.
    pub fn line_text(&self, line: usize) -> String {
        if line >= self.rope.len_lines() {
            return String::new();
        }
        let slice = self.rope.line(line);
        let mut s = slice.to_string();
        if s.ends_with('\n') {
            s.pop();
        }
        s
    }

    /// Char count of a line, excluding its trailing newline (a `\r`
    /// before it counts, as in [`Buffer::line_text`]).
    pub fn line_len(&self, line: usize) -> usize {
        if line >= self.rope.len_lines() {
            return 0;
        }
        let slice = self.rope.line(line);
        let n = slice.len_chars();
        n - usize::from(n > 0 && slice.char(n - 1) == '\n')
    }

    /// Absolute char index of a cursor position.
    pub fn char_index(&self, at: Cursor) -> usize {
        let line = at.line.min(self.rope.len_lines().saturating_sub(1));
        let base = self.rope.line_to_char(line);
        (base + at.col.min(self.line_len(line))).min(self.rope.len_chars())
    }

    /// Word count over the whole buffer, for the status line. Exact on every
    /// call: the count kept from the last revision is corrected by the lines
    /// between the two texts' shared start and shared end, which for a
    /// keystroke is the line it was typed on.
    pub fn word_count(&self) -> usize {
        let mut memo = self.words.borrow_mut();
        let n = match memo.as_ref() {
            Some(m) if m.revision == self.revision => return m.count,
            // A reload or a merged diff replaces the text whole: nothing is
            // shared, and one count of the new text beats comparing both.
            Some(m) if shares_chunks(&m.rope, &self.rope) => {
                let (head, tail) = shared_ends(&m.rope, &self.rope);
                // Widened to whole lines on both sides: a word never runs across
                // a newline, so what lies outside the span counts the same in
                // both texts, and only the span itself has to be read twice.
                let words = |r: &Rope| {
                    let start = r.line_to_byte(r.byte_to_line(head));
                    let next = r.byte_to_line(r.len_bytes() - tail) + 1;
                    let end = if next < r.len_lines() { r.line_to_byte(next) } else { r.len_bytes() };
                    count_words(r.byte_slice(start..end))
                };
                m.count + words(&self.rope) - words(&m.rope)
            }
            _ => count_words(self.rope.slice(..)),
        };
        *memo = Some(WordMemo { revision: self.revision, rope: self.rope.clone(), count: n });
        n
    }

    pub fn display_name(&self) -> String {
        match &self.path {
            Some(p) => name_of(p),
            None => "[no name]".to_string(),
        }
    }
}

/// A path as the status line and error messages name it: the file name alone,
/// falling back to the whole path when there isn't one.
/// Refuse `:w other.md` onto a name already in use, as `:w!` would write
/// over it. `taken`, not `exists`: a link to a missing file is a name in use
/// too, by whoever made the link, and `:w!` writes through it, making the
/// file the link names (the link stays). The message says which it is.
fn refuse_taken(path: &Path) -> Result<()> {
    if !ops::taken(path)? {
        return Ok(());
    }
    if !path.exists() {
        anyhow::bail!("{} is a broken link — :w! to write the file it names", name_of(path));
    }
    anyhow::bail!("{} exists — :w! to overwrite", name_of(path))
}

fn name_of(path: &Path) -> String {
    path.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

/// Whether two spellings name one file: `notes.md` and `./notes.md` do, and
/// so does a symlink and what it points at.
fn same_path(a: &Path, b: &Path) -> bool {
    a == b
        || matches!(
            (std::fs::canonicalize(a), std::fs::canonicalize(b)),
            (Ok(x), Ok(y)) if x == y
        )
}

/// Whether `a` and `b` are one file on disk (links followed): the same
/// device and inode. Unix only; elsewhere `same_path`'s canonical paths are
/// all there is.
#[cfg(unix)]
fn same_inode(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    matches!(
        (std::fs::metadata(a), std::fs::metadata(b)),
        (Ok(x), Ok(y)) if x.dev() == y.dev() && x.ino() == y.ino()
    )
}

#[cfg(not(unix))]
fn same_inode(_: &Path, _: &Path) -> bool {
    false
}


/// A word count and the text it was taken from. Cloning a rope shares its
/// chunks, so keeping the text costs only the chunks an edit later replaces.
struct WordMemo {
    revision: u64,
    rope: Rope,
    count: usize,
}

/// Words as runs of non-whitespace.
fn count_words(text: ropey::RopeSlice) -> usize {
    let mut n = 0;
    let mut in_word = false;
    for c in text.chars() {
        if c.is_whitespace() {
            in_word = false;
        } else if !in_word {
            in_word = true;
            n += 1;
        }
    }
    n
}

/// Whether `new` still shares its first or its last chunk with `old`, an
/// earlier clone of the rope it was edited from. An ordinary edit leaves one of
/// the two in place in any rope bigger than a chunk or two; text replaced
/// whole (`replace_all`, behind a reload and a merged diff) shares neither,
/// and then `shared_ends` would only compare the two texts byte by byte to
/// find what a caller can assume outright: that everything changed.
pub(crate) fn shares_chunks(old: &Rope, new: &Rope) -> bool {
    let same = |a: Option<&str>, b: Option<&str>| match (a, b) {
        (Some(a), Some(b)) => a.as_ptr() == b.as_ptr() && a.len() == b.len(),
        _ => false,
    };
    fn last(r: &Rope) -> Option<&str> {
        r.chunks_at_byte(r.len_bytes()).0.prev()
    }
    same(old.chunks().next(), new.chunks().next()) || same(last(old), last(new))
}

/// How many bytes two texts share at the start, and how many at the end after
/// that, in that order (so the two never overlap).
///
/// `old` is an earlier clone of the rope `new` was edited from. An edit copies
/// only the chunks it touches, so every chunk the two still share is the SAME
/// chunk in memory: comparing chunk addresses skips everything an edit did not
/// reach without reading it, and only the chunks around the edit are compared
/// byte by byte. Two unrelated ropes share no chunks and are compared whole,
/// which is slow but still exact.
pub(crate) fn shared_ends(old: &Rope, new: &Rope) -> (usize, usize) {
    // A live chunk of `old` cannot share an address with a chunk `new` made
    // later, since `old` keeps its own alive: the same address means the same
    // text.
    let same = |a: &str, b: &str| a.as_ptr() == b.as_ptr() && a.len() == b.len();
    let shortest = old.len_bytes().min(new.len_bytes());

    let mut head = 0;
    for (a, b) in old.chunks().zip(new.chunks()) {
        if !same(a, b) {
            break;
        }
        head += a.len();
    }
    let (mut a, mut b) = (old.bytes_at(head), new.bytes_at(head));
    while head < shortest && a.next() == b.next() {
        head += 1;
    }

    let room = shortest - head;
    let mut tail = 0;
    let (mut a, mut b) = (old.chunks_at_byte(old.len_bytes()).0, new.chunks_at_byte(new.len_bytes()).0);
    while let (Some(x), Some(y)) = (a.prev(), b.prev()) {
        if !same(x, y) || tail + x.len() > room {
            break;
        }
        tail += x.len();
    }
    let (mut a, mut b) = (old.bytes_at(old.len_bytes() - tail), new.bytes_at(new.len_bytes() - tail));
    while tail < room && a.prev() == b.prev() {
        tail += 1;
    }
    (head, tail)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::cursor::Cursor;

    /// `take_dirty` brackets every line a run of edits touched, in the text
    /// as it now stands, by the rope's own line breaks.
    #[test]
    fn dirty_lines_bracket_every_edit() {
        let text = b"0\n1\n2\n3\n4\n5\n".to_vec();
        let mut b = Buffer::unnamed(text.clone()).unwrap();
        b.insert_str(Cursor::new(4, 0), "x\ny\n"); // lines 4..=6
        assert_eq!(b.take_dirty(), Some((4, 6)));
        assert_eq!(b.take_dirty(), None, "taken");

        // An edit above an earlier one moves it down; the range follows.
        b.insert_str(Cursor::new(4, 0), "x\ny\n");
        b.insert_str(Cursor::new(1, 0), "new\n");
        assert_eq!(b.take_dirty(), Some((1, 7)));

        // A delete above it moves it up.
        let mut b = Buffer::unnamed(text.clone()).unwrap();
        b.insert_str(Cursor::new(4, 0), "x\ny\n");
        let at = b.rope.line_to_char(2);
        b.delete_chars(at, at + 2);
        assert_eq!(b.take_dirty(), Some((2, 5)));

        // U+2028 is not a break: the edit stays on one line.
        let mut b = Buffer::unnamed(text.clone()).unwrap();
        b.insert_str(Cursor::new(1, 0), "p\u{2028}q");
        assert_eq!(b.take_dirty(), Some((1, 1)));

        // Two edits far apart that keep the line count between them: every
        // line from the first to the second is in the range.
        let ten = b"0\n1\n2\n3\n4\n5\n6\n7\n8\n9\n".to_vec();
        let mut b = Buffer::unnamed(ten).unwrap();
        b.insert_str(Cursor::new(3, 0), "new\n");
        let at = b.rope.line_to_char(8);
        b.delete_chars(at, at + 2);
        assert_eq!(b.take_dirty(), Some((3, 8)));
    }

    /// Undo and redo write the rope directly; they record the whole span of
    /// what they put back, not just where it starts.
    #[test]
    fn undo_and_redo_record_what_they_put_back() {
        let mut b = Buffer::unnamed(b"0\n1\n2\n3\n4\n5\n".to_vec()).unwrap();
        b.history.begin_group(None);
        let at = b.rope.line_to_char(2);
        b.delete_chars(at, at + 4); // lines "2" and "3"
        b.history.end_group();
        b.take_dirty();
        b.undo();
        assert_eq!(b.take_dirty(), Some((2, 4)), "undo put two lines back");

        let mut b = Buffer::unnamed(b"0\n1\n2\n".to_vec()).unwrap();
        b.history.begin_group(None);
        b.insert_str(Cursor::new(1, 0), "x\ny\n");
        b.history.end_group();
        b.undo();
        b.take_dirty();
        b.redo();
        assert_eq!(b.take_dirty(), Some((1, 3)), "redo put two lines back");
    }

    /// Deleting the `\n` of a `\r\n` leaves a lone `\r`, which is an
    /// ordinary character: the two lines join, and the first line touched
    /// is the one the `\r` is on.
    #[test]
    fn a_lone_carriage_return_keeps_the_first_line() {
        let mut b = Buffer::empty();
        b.rope = ropey::Rope::from_str("a\r\nb\nc\n");
        assert_eq!(b.rope.len_lines(), 4);
        b.delete_chars(2, 3);
        assert_eq!(b.rope.to_string(), "a\rb\nc\n");
        assert_eq!(b.rope.len_lines(), 3, "the lone \\r does not break the line");
        assert_eq!(b.line_text(0), "a\rb");
        assert_eq!(b.take_dirty(), Some((0, 0)));
    }

    /// Piped text has no name and nothing unsaved, and keeps its line ending
    /// for the `:w` that names it.
    #[test]
    fn piped_text_is_unnamed_and_clean() {
        let b = Buffer::unnamed(b"# Title\r\nBody\r\n".to_vec()).unwrap();
        assert!(b.path.is_none());
        assert!(!b.modified);
        assert_eq!(b.syntax, Syntax::Markdown);
        assert_eq!(b.line_ending, LineEnding::Crlf);
        assert_eq!(b.line_text(0), "# Title");

        let err = Buffer::unnamed(b"ok\xff".to_vec()).err().expect("refused");
        assert!(err.to_string().starts_with("stdin is not valid UTF-8"), "{err}");
    }

    /// Words are counted on runs of non-whitespace, so punctuation and CJK
    /// come out the way a writer expects to be told.
    #[test]
    fn words_are_runs_of_non_whitespace() {
        let mut b = Buffer::empty();
        b.rope = Rope::from_str("one two\n\nthree  four\tfive\n");
        assert_eq!(b.word_count(), 5);

        b.rope = Rope::from_str("");
        b.revision += 1;
        assert_eq!(b.word_count(), 0);

        b.rope = Rope::from_str("   \n \t \n");
        b.revision += 1;
        assert_eq!(b.word_count(), 0, "whitespace alone is no words");
    }

    /// The count is memoized against the revision. Without it the status line
    /// re-counted the whole document on every frame, including the frames where
    /// only the cursor moved.
    #[test]
    fn the_word_count_is_taken_once_per_revision() {
        let mut b = Buffer::empty();
        b.rope = Rope::from_str("alpha beta gamma\n");
        assert_eq!(b.word_count(), 3);

        // Swap the text WITHOUT bumping the revision: the memo is expected to
        // answer, which is what proves it answered rather than re-counted.
        b.rope = Rope::from_str("one two three four five\n");
        assert_eq!(b.word_count(), 3, "same revision, memoized answer");

        b.revision += 1;
        assert_eq!(b.word_count(), 5, "a new revision re-counts");
    }

    /// An edit through the primitives bumps the revision, so the count follows
    /// the text without anyone having to invalidate it by hand.
    #[test]
    fn editing_moves_the_count_along() {
        let mut b = Buffer::empty();
        b.insert_exact(Cursor::new(0, 0), "one two\n");
        assert_eq!(b.word_count(), 2);
        b.insert_str(Cursor::new(0, 7), " three");
        assert_eq!(b.word_count(), 3);
        let idx = b.rope.len_chars();
        b.delete_chars(idx.saturating_sub(6), idx);
        assert_eq!(b.word_count(), 2);
    }

    /// The count is corrected from the lines an edit touched, not re-read; it
    /// has to come out exactly as a full count would, wherever the edit falls:
    /// inside a word, across a line break, joining two words, at either end,
    /// in multi-byte text, and through undo.
    #[test]
    fn the_corrected_count_matches_a_full_count() {
        let full = |b: &Buffer| count_words(b.rope.slice(..));
        let mut b = Buffer::empty();
        let text: String = (0..3000).map(|i| format!("wörd {i} two\tthree  \n")).collect();
        b.insert_exact(Cursor::new(0, 0), &text);
        assert_eq!(b.word_count(), full(&b));
        let mut seed = 7u64;
        let mut next = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        for step in 0..400 {
            let len = b.rope.len_chars();
            match next(5) {
                0 => {
                    let piece = ["x", " ", "\n", "a b", "é\n\nz", ""][next(6)];
                    let at = next(len + 1);
                    let line = b.rope.char_to_line(at);
                    let col = at - b.rope.line_to_char(line);
                    b.insert_str(Cursor::new(line, col), piece);
                }
                1 if len > 0 => {
                    let from = next(len);
                    let to = (from + 1 + next(40)).min(len);
                    b.delete_chars(from, to);
                }
                2 => {
                    b.undo();
                }
                3 if step % 50 == 0 => {
                    // A reload: the text replaced whole, sharing no chunks.
                    let text = b.rope.to_string().replacen("two", "two more", 3);
                    b.replace_all(&text);
                }
                _ => {}
            }
            assert_eq!(b.word_count(), full(&b), "step {step}");
        }
    }

    /// The shared start and end are exact, never overlap, and do not depend on
    /// the two ropes sharing chunks.
    #[test]
    fn shared_ends_are_exact() {
        let check = |a: &str, b: &str| {
            let (old, new) = (Rope::from_str(a), Rope::from_str(b));
            let (head, tail) = shared_ends(&old, &new);
            let common = |x: &mut dyn Iterator<Item = (u8, u8)>| x.take_while(|(p, q)| p == q).count();
            let want_head = common(&mut a.bytes().zip(b.bytes()));
            let room = a.len().min(b.len()) - want_head;
            let want_tail = common(&mut a.bytes().rev().zip(b.bytes().rev())).min(room);
            assert_eq!((head, tail), (want_head, want_tail), "{a:?} → {b:?}");
        };
        check("", "");
        check("abc", "abc");
        check("abc", "abxc");
        check("aaaa", "aa");
        check("one\ntwo\n", "one\n\ntwo\n");
        check("x", "");
        check("ab", "ba");

        // Through the chunk path: an edit in the middle of a large rope.
        let text: String = (0..5000).map(|i| format!("line {i}\n")).collect();
        let old = Rope::from_str(&text);
        let mut new = old.clone();
        let at = new.line_to_char(2500);
        new.insert(at, "new\n");
        let (head, tail) = shared_ends(&old, &new);
        assert_eq!(head, new.line_to_byte(2500));
        assert_eq!(head + tail + 4, new.len_bytes());
    }

    /// `line_len` and `line_text` agree, and both drop the terminator — the
    /// pair every motion and every render measurement is built on.
    #[test]
    fn a_lines_length_excludes_its_terminator() {
        let mut b = Buffer::empty();
        b.rope = Rope::from_str("abc\nde\n");
        assert_eq!(b.line_text(0), "abc");
        assert_eq!(b.line_len(0), 3);
        assert_eq!(b.line_text(1), "de");
        assert_eq!(b.line_len(1), 2);
        // Past the end is empty rather than a panic: motions clamp against it.
        assert_eq!(b.line_text(99), "");
        assert_eq!(b.line_len(99), 0);
    }

    /// A trailing newline ends the last line rather than opening another, so
    /// `last_line` is one short of ropey's count exactly when the text ends
    /// in `\n` — and never below line 0.
    #[test]
    fn the_last_line_ignores_the_empty_string_after_a_trailing_newline() {
        let mut b = Buffer::empty();
        let cases = [
            ("", 0),
            ("\n", 0),
            ("one", 0),
            ("one\ntwo", 1),
            ("one\ntwo\n", 1),
            ("one\n\n", 1),
        ];
        for (text, last) in cases {
            b.rope = Rope::from_str(text);
            assert_eq!(b.last_line(), last, "{text:?}");
        }
    }

    /// `char_index` clamps on both axes. Every edit primitive goes through it,
    /// so an out-of-range cursor must land somewhere valid rather than panic
    /// inside ropey.
    #[test]
    fn char_index_clamps_rather_than_panics() {
        let mut b = Buffer::empty();
        b.rope = Rope::from_str("abc\nde\n");
        assert_eq!(b.char_index(Cursor::new(0, 0)), 0);
        assert_eq!(b.char_index(Cursor::new(1, 1)), 5);
        assert_eq!(b.char_index(Cursor::new(0, 99)), 3, "column clamps to the line");
        assert!(b.char_index(Cursor::new(99, 99)) <= b.rope.len_chars());
    }

    /// A fresh, empty directory under the system temp dir.
    fn dir(tag: &str) -> PathBuf {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static N: AtomicUsize = AtomicUsize::new(0);
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let n = N.fetch_add(1, Ordering::Relaxed);
        let d = std::env::temp_dir().join(format!("shoin-buf-{tag}-{t}-{n}"));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn policy() -> SavePolicy {
        SavePolicy {
            trim_trailing_whitespace: false,
            final_newline: save::FinalNewline::Preserve,
            insert_mode: false,
        }
    }

    /// Writes `bytes` with an mtime an hour back, so the next write is
    /// certain to move it.
    fn write_old(path: &Path, bytes: &[u8]) {
        std::fs::write(path, bytes).unwrap();
        let past = SystemTime::now() - std::time::Duration::from_secs(3600);
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(past)
            .unwrap();
    }

    /// Read-only mode is where a file is watched, so a reload there must
    /// take the new text. It used to keep the old text, record the new
    /// mtime and report success.
    #[test]
    fn a_read_only_buffer_reloads_the_new_text() {
        let d = dir("ro-reload");
        let path = d.join("n.md");
        write_old(&path, b"one\n");
        let mut b = Buffer::open(path.clone(), &[]).unwrap();
        b.read_only = true;
        let before = b.disk_mtime;

        std::fs::write(&path, b"two\nthree\n").unwrap();
        assert!(b.reload(&[]).unwrap(), "reported as replaced");
        assert_eq!(b.rope.to_string(), "two\nthree\n");
        assert!(b.read_only, "still read-only");
        assert!(!b.modified);
        assert_ne!(b.disk_mtime, before);

        // The reader cannot undo while reading.
        assert!(!b.undo());
        assert_eq!(b.rope.to_string(), "two\nthree\n");

        // Leaving read-only: clean, and `u` takes the reload back in one step.
        b.read_only = false;
        assert!(!b.modified);
        assert!(b.undo());
        assert_eq!(b.rope.to_string(), "one\n");
        assert!(b.modified, "holding text the file does not have");
        assert!(b.redo());
        assert_eq!(b.rope.to_string(), "two\nthree\n");
        assert!(!b.modified, "back at what the disk holds");
        std::fs::remove_dir_all(&d).ok();
    }

    /// A read-only reload takes the file's line ending and final newline
    /// too, so the next save writes the file's own bytes.
    #[test]
    fn a_read_only_reload_keeps_crlf_and_a_missing_final_newline() {
        let d = dir("ro-crlf");
        let path = d.join("n.md");
        write_old(&path, b"one\n");
        let mut b = Buffer::open(path.clone(), &[]).unwrap();
        b.read_only = true;

        std::fs::write(&path, b"a\r\nb\r\nc").unwrap();
        assert!(b.reload(&[]).unwrap());
        assert_eq!(b.rope.to_string(), "a\nb\nc\n", "the lines, each with its newline");
        assert_eq!(b.line_ending, LineEnding::Crlf);
        assert!(!b.final_newline);

        b.read_only = false;
        b.save(policy(), false).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"a\r\nb\r\nc");
        std::fs::remove_dir_all(&d).ok();
    }

    /// `replace_all` says whether it replaced, and a refusal changes
    /// nothing: no text, no history step, no half-done group.
    #[test]
    fn replace_all_reports_a_refusal() {
        let mut b = Buffer::unnamed(b"old\n".to_vec()).unwrap();
        b.read_only = true;
        assert!(!b.replace_all("new\n"));
        assert_eq!(b.rope.to_string(), "old\n");

        b.read_only = false;
        b.readonly_ranges.push(1..2);
        assert!(!b.replace_all("new\n"));
        assert_eq!(b.rope.to_string(), "old\n");
        assert!(!b.undo(), "nothing was recorded");

        b.readonly_ranges.clear();
        assert!(b.replace_all("new\n"));
        assert_eq!(b.rope.to_string(), "new\n");
        assert!(b.undo());
        assert_eq!(b.rope.to_string(), "old\n", "one step");
    }

    /// A save that trims the text on the way out trims the buffer the same
    /// way, so the two agree, and `u` brings the trimmed spaces back as one
    /// step. The final newline is the bytes'
    /// alone: the buffer keeps its lines.
    #[test]
    fn the_buffer_takes_what_the_save_wrote() {
        let d = dir("trim-sync");
        let path = d.join("n.md");
        write_old(&path, b"x\n");
        let mut b = Buffer::open(path.clone(), &[]).unwrap();
        b.replace_all("a \nb  \nc\n```\nd \n```\ne\t\n\n\n");
        let typed = b.rope.to_string();
        let trim = SavePolicy {
            trim_trailing_whitespace: true,
            final_newline: save::FinalNewline::Never,
            ..policy()
        };

        // Cursor off the trimmed lines, as after `:` from Normal mode on a
        // line with nothing to trim.
        b.cursor = Cursor::new(2, 0);
        b.save(trim, false).unwrap();
        let disk = std::fs::read_to_string(&path).unwrap();
        assert_eq!(disk, "a\nb  \nc\n```\nd \n```\ne\n\n");
        assert_eq!(b.rope.to_string(), format!("{disk}\n"), "the file's lines, the last newline the policy's");
        assert!(!b.modified);
        // The file is what a save of this buffer writes, as often as it is
        // saved. (Read back, `never` makes its last empty line the file's
        // final newline, as Neovim's 'noeol' does.)
        b.save(trim, false).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), disk);
        assert!(!b.modified);

        assert!(b.undo());
        assert_eq!(b.rope.to_string(), typed, "one step");
        assert!(b.modified, "holding text the file does not have");

        // And the other way: `always` gives the file its final newline, and
        // the buffer keeps its lines.
        write_old(&path, b"x");
        let mut b = Buffer::open(path.clone(), &[]).unwrap();
        b.replace_all("a \nb");
        let always = SavePolicy { final_newline: save::FinalNewline::Always, ..trim };
        b.save(always, false).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "a\nb\n");
        assert_eq!(b.rope.to_string(), "a\nb");
        assert!(!b.modified);
        std::fs::remove_dir_all(&d).ok();
    }

    /// A cursor past the end of its line is typing there (an autosave in
    /// Insert mode): that line keeps its space, and the insert's open group
    /// is open again afterwards, so the session stays one undo step.
    #[test]
    fn a_save_mid_insert_keeps_the_typing_line_and_the_group() {
        let d = dir("trim-insert");
        let path = d.join("n.md");
        write_old(&path, b"x\n");
        let mut b = Buffer::open(path.clone(), &[]).unwrap();
        b.replace_all("a \nword \n");
        b.cursor = Cursor::new(1, 5);
        let trim = SavePolicy {
            trim_trailing_whitespace: true,
            final_newline: save::FinalNewline::Preserve,
            insert_mode: true,
        };

        b.history.begin_group(Some(b.cursor));
        b.save(trim, false).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "a\nword \n");
        assert_eq!(b.rope.to_string(), "a\nword \n");
        assert!(b.history.is_grouping(), "the insert's group is open again");

        b.insert_str(Cursor::new(1, 5), "n");
        b.insert_str(Cursor::new(1, 6), "e");
        b.history.end_group();
        assert!(b.undo());
        assert_eq!(b.rope.to_string(), "a\nword \n", "the typing is one step");
        std::fs::remove_dir_all(&d).ok();
    }

    /// Read-only mode can still `:w`, but cannot take the trim: the file gets
    /// the text untrimmed, so the two still agree. Its final newline follows
    /// the policy, which is no edit.
    #[test]
    fn a_read_only_buffer_is_written_as_it_stands() {
        let d = dir("trim-ro");
        let path = d.join("n.md");
        write_old(&path, b"a \nb\n\n");
        let mut b = Buffer::open(path.clone(), &[]).unwrap();
        b.read_only = true;
        let policy = SavePolicy {
            trim_trailing_whitespace: true,
            final_newline: save::FinalNewline::Never,
            ..policy()
        };
        b.save(policy, true).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "a \nb\n");
        assert_eq!(b.rope.to_string(), "a \nb\n\n");
        std::fs::remove_dir_all(&d).ok();
    }

    fn trim_never() -> SavePolicy {
        SavePolicy {
            trim_trailing_whitespace: true,
            final_newline: save::FinalNewline::Never,
            ..policy()
        }
    }

    /// The newline a save drops can sit before a last line of spaces, not at
    /// the very end: the buffer once kept `foo\n ` while the file got `foo`.
    /// The buffer takes the trim; the newline is the bytes' alone.
    #[test]
    fn a_trimmed_last_line_and_its_newline_both_go() {
        let d = dir("trim-last");
        let path = d.join("n.md");
        for (typed, saved, kept) in [("foo\n  ", "foo", "foo\n"), ("a\n\n ", "a\n", "a\n\n")] {
            write_old(&path, b"x");
            let mut b = Buffer::open(path.clone(), &[]).unwrap();
            b.replace_all(typed);
            b.cursor = Cursor::new(0, 0);
            b.save(trim_never(), false).unwrap();
            assert_eq!(std::fs::read_to_string(&path).unwrap(), saved);
            assert_eq!(b.rope.to_string(), kept, "the buffer follows for {typed:?}");
            assert!(!b.modified);
        }
        std::fs::remove_dir_all(&d).ok();
    }

    /// Undo to an older version, then save: taking the trim would be a new
    /// change and drop the redo stack. The file is trimmed, the buffer and its
    /// redo are left, and the buffer says it differs from the file.
    #[test]
    fn a_trimming_save_keeps_the_redo_stack() {
        let d = dir("trim-redo");
        let path = d.join("n.md");
        write_old(&path, b"x\n");
        let mut b = Buffer::open(path.clone(), &[]).unwrap();
        b.replace_all("a \nb\n");
        b.replace_all("a \nnewer\n");
        assert!(b.undo());
        b.cursor = Cursor::new(1, 0);

        b.save(trim_never(), false).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "a\nb");
        assert_eq!(b.rope.to_string(), "a \nb\n", "the buffer is untouched");
        assert!(b.modified, "and does not claim to match the file");
        assert!(b.redo(), "redo survived");
        assert_eq!(b.rope.to_string(), "a \nnewer\n");
        std::fs::remove_dir_all(&d).ok();
    }

    /// A dropped final newline is the bytes' alone: the empty last line it
    /// ends stays, with the cursor on it.
    #[test]
    fn the_cursor_stays_on_the_text() {
        let d = dir("trim-cursor");
        let path = d.join("n.md");
        write_old(&path, b"x");
        let mut b = Buffer::open(path.clone(), &[]).unwrap();
        b.replace_all("a\n\n");
        b.cursor = Cursor::new(1, 0);
        b.save(trim_never(), false).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "a\n");
        assert_eq!(b.rope.to_string(), "a\n\n");
        assert_eq!(b.last_line(), 1);
        assert_eq!((b.cursor.line, b.cursor.col), (1, 0));

        // Normal mode on a trailing space: the column comes back too.
        b.replace_all("word \t\nx");
        b.cursor = Cursor::new(0, 5);
        b.save(trim_never(), false).unwrap();
        assert_eq!(b.rope.to_string(), "word\nx");
        assert_eq!((b.cursor.line, b.cursor.col), (0, 3));
        std::fs::remove_dir_all(&d).ok();
    }

    /// Mid-insert, a cursor anywhere in the trailing spaces is typing there;
    /// one before them is not, and Normal mode never is.
    #[test]
    fn the_typing_line_is_kept_from_the_start_of_its_spaces() {
        let d = dir("trim-typing");
        let path = d.join("n.md");
        let insert = SavePolicy { insert_mode: true, ..trim_never() };
        for (col, policy, saved) in [
            (6, insert, "word \t\nx"),
            (5, insert, "word \t\nx"),
            (4, insert, "word \t\nx"),
            (3, insert, "word\nx"),
            (5, trim_never(), "word\nx"),
        ] {
            write_old(&path, b"x");
            let mut b = Buffer::open(path.clone(), &[]).unwrap();
            // A tab, so it is not a hard break and would be trimmed.
            b.replace_all("word \t\nx");
            b.cursor = Cursor::new(0, col);
            b.save(policy, false).unwrap();
            assert_eq!(b.rope.to_string(), saved, "col {col}, insert {}", policy.insert_mode);
        }
        std::fs::remove_dir_all(&d).ok();
    }

    /// The destination's name decides the Markdown rules, not the buffer's
    /// old one: `:saveas notes.md` from a `.txt` keeps a hard break.
    #[test]
    fn markdown_rules_follow_the_destination() {
        let d = dir("trim-dest");
        let txt = d.join("n.txt");
        write_old(&txt, b"x\n");
        let mut b = Buffer::open(txt.clone(), &[".txt".to_string()]).unwrap();
        b.replace_all("a  \nb\n");
        b.cursor = Cursor::new(1, 0);
        let trim = SavePolicy { trim_trailing_whitespace: true, ..policy() };

        b.write_copy(&d.join("copy.md"), trim, false).unwrap();
        assert_eq!(std::fs::read_to_string(d.join("copy.md")).unwrap(), "a  \nb\n");
        b.save_as(d.join("notes.md"), trim, false).unwrap();
        assert_eq!(std::fs::read_to_string(d.join("notes.md")).unwrap(), "a  \nb\n");
        b.save_as(d.join("plain.txt"), trim, false).unwrap();
        assert_eq!(std::fs::read_to_string(d.join("plain.txt")).unwrap(), "a\nb\n");
        std::fs::remove_dir_all(&d).ok();
    }

    /// `:w other.md` and `:saveas other.md` onto a link to a missing file are
    /// refused like any taken name, and say it is a link. `:w!` writes
    /// through it: the file the link names is made, and the link stays.
    #[cfg(unix)]
    #[test]
    fn a_dangling_link_is_not_written_over_without_bang() {
        let d = dir("dangling");
        let link = d.join("other.md");
        std::os::unix::fs::symlink(d.join("gone.md"), &link).unwrap();
        let mut b = Buffer::open(d.join("n.md"), &[]).unwrap();
        b.replace_all("text\n");
        b.save(policy(), false).unwrap();

        let err = b.write_copy(&link, policy(), false).unwrap_err().to_string();
        assert_eq!(err, "other.md is a broken link — :w! to write the file it names");
        let err = b.save_as(link.clone(), policy(), false).unwrap_err().to_string();
        assert!(err.contains("broken link — :w! to write the file it names"), "got: {err}");
        assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert!(std::fs::symlink_metadata(d.join("gone.md")).is_err());
        assert_eq!(b.path.as_deref(), Some(d.join("n.md").as_path()));

        b.write_copy(&link, policy(), true).unwrap();
        assert_eq!(std::fs::read_to_string(d.join("gone.md")).unwrap(), "text\n");
        assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        // A file there now: the plain message.
        let err = b.write_copy(&link, policy(), false).unwrap_err().to_string();
        assert!(err.contains("other.md exists — :w! to overwrite"), "got: {err}");
        std::fs::remove_dir_all(&d).ok();
    }

    /// `shoin link.md` on a link to a missing file, then `:w`: the file is
    /// made at the far end of the link, as vim does, and the link stays. Its
    /// own file is not a name taken by somebody else: the guard against that
    /// is for `:w other.md` (see `a_dangling_link_is_not_written_over_without_bang`).
    #[cfg(unix)]
    #[test]
    fn its_own_broken_link_is_written_through() {
        let d = dir("own-dangling");
        let link = d.join("link.md");
        std::os::unix::fs::symlink("gone.md", &link).unwrap();
        let mut b = Buffer::open(link.clone(), &[]).unwrap();
        b.replace_all("text\n");
        b.save(policy(), false).unwrap();
        assert_eq!(std::fs::read_to_string(d.join("gone.md")).unwrap(), "text\n");
        assert_eq!(std::fs::read_link(&link).unwrap(), Path::new("gone.md"), "the link is still a link");
        assert!(!b.modified);

        // Its target deleted while it is open: `:w` makes it again, and the
        // mtime it records is the new file's, so the next `:w` is not
        // refused as changed on disk.
        std::fs::remove_file(d.join("gone.md")).unwrap();
        b.replace_all("more\n");
        b.save(policy(), false).unwrap();
        b.replace_all("again\n");
        b.save(policy(), false).unwrap();
        assert_eq!(std::fs::read_to_string(d.join("gone.md")).unwrap(), "again\n");
        assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        std::fs::remove_dir_all(&d).ok();
    }

    /// Opened on a missing file, which somebody else then makes: `:w` is
    /// refused rather than writing over it unseen, and `:w!` writes. vim's W13.
    #[test]
    fn a_file_created_after_opening_it_missing_is_not_written_over() {
        let d = dir("created");
        let path = d.join("x.md");
        let mut b = Buffer::open(path.clone(), &[]).unwrap();
        b.replace_all("mine\n");
        std::fs::write(&path, "another program's\n").unwrap();
        let err = b.save(policy(), false).unwrap_err().to_string();
        assert_eq!(err, "x.md was created after you opened it — :w! to overwrite");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "another program's\n");
        b.save(policy(), true).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "mine\n");
        // From then on it is this buffer's file, and `:w` is plain again.
        b.replace_all("more\n");
        b.save(policy(), false).unwrap();

        // A first save of its own clears it the same way.
        let mut c = Buffer::open(d.join("y.md"), &[]).unwrap();
        c.replace_all("one\n");
        c.save(policy(), false).unwrap();
        c.replace_all("two\n");
        c.save(policy(), false).unwrap();
        assert_eq!(std::fs::read_to_string(d.join("y.md")).unwrap(), "two\n");
        std::fs::remove_dir_all(&d).ok();
    }

    /// `link.md` → missing `gone.md`, both open: `:w` in `link.md` makes
    /// `gone.md` through the link, and `:w` in the `gone.md` buffer then
    /// refuses rather than writing over it. And the other way round.
    #[cfg(unix)]
    #[test]
    fn two_buffers_on_one_missing_file_through_a_link_do_not_overwrite_each_other() {
        let d = dir("two-on-one");
        let (link, gone) = (d.join("link.md"), d.join("gone.md"));
        std::os::unix::fs::symlink("gone.md", &link).unwrap();
        let mut via_link = Buffer::open(link.clone(), &[]).unwrap();
        let mut direct = Buffer::open(gone.clone(), &[]).unwrap();
        via_link.replace_all("through the link\n");
        direct.replace_all("direct\n");
        via_link.save(policy(), false).unwrap();
        let err = direct.save(policy(), false).unwrap_err().to_string();
        assert!(err.contains("gone.md was created after you opened it"), "got: {err}");
        assert_eq!(std::fs::read_to_string(&gone).unwrap(), "through the link\n");

        std::fs::remove_file(&gone).unwrap();
        let mut via_link = Buffer::open(link.clone(), &[]).unwrap();
        let mut direct = Buffer::open(gone.clone(), &[]).unwrap();
        via_link.replace_all("through the link\n");
        direct.replace_all("direct\n");
        direct.save(policy(), false).unwrap();
        let err = via_link.save(policy(), false).unwrap_err().to_string();
        assert!(err.contains("link.md was created after you opened it"), "got: {err}");
        assert_eq!(std::fs::read_to_string(&gone).unwrap(), "direct\n");
        assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        std::fs::remove_dir_all(&d).ok();
    }

    /// A reload that cannot replace the text is an error, and leaves the
    /// mtime alone so the next check tries again.
    #[test]
    fn a_refused_reload_is_an_error_and_keeps_the_old_mtime() {
        let d = dir("refused");
        let path = d.join("n.md");
        write_old(&path, b"one\n");
        let mut b = Buffer::open(path.clone(), &[]).unwrap();
        b.readonly_ranges.push(0..1);
        let before = b.disk_mtime;

        std::fs::write(&path, b"two\n").unwrap();
        assert!(b.reload(&[]).is_err());
        assert_eq!(b.rope.to_string(), "one\n");
        assert_eq!(b.disk_mtime, before);
        std::fs::remove_dir_all(&d).ok();
    }

    /// Characters other text tools treat as line breaks. Shoin breaks lines
    /// on `\n` only, so each of these sits inside its line.
    const NOT_BREAKS: [&str; 6] = ["\u{2028}", "\u{2029}", "\u{85}", "\x0b", "\x0c", "\r"];

    /// One line holding the character is one line: the line count, its
    /// length and its text agree with what the screen shows, and typing at
    /// the end of it lands at the real end, not after the character.
    #[test]
    fn only_a_newline_breaks_a_line() {
        for sep in NOT_BREAKS {
            let text = format!("abc{sep}def\n");
            let mut b = Buffer::unnamed(text.clone().into_bytes()).unwrap();
            assert_eq!(b.line_count(), 2, "{sep:?}: the line and the empty one after it");
            assert_eq!(b.last_line(), 0, "{sep:?}");
            assert_eq!(b.line_text(0), format!("abc{sep}def"), "{sep:?}");
            assert_eq!(b.line_len(0), 7, "{sep:?}");

            // What `A` then `Q` does: insert at the end of the line.
            let end = Cursor::new(0, b.line_len(0));
            assert!(b.insert_str(end, "Q"));
            assert_eq!(b.rope.to_string(), format!("abc{sep}defQ\n"), "{sep:?}");
            assert_eq!(b.rope.char_to_line(7), 0, "{sep:?}: Q is on line 0");

            // What `dd` on the line removes: all of it.
            let to = b.rope.line_to_char(1);
            b.delete_chars(0, to);
            assert_eq!(b.rope.to_string(), "", "{sep:?}");
        }
    }

    /// The characters are kept as they are on load and written back as they
    /// were, in an LF file and in a CRLF one.
    #[test]
    fn a_file_with_them_saves_byte_for_byte() {
        let d = dir("seps");
        for (i, sep) in NOT_BREAKS.iter().enumerate() {
            for (j, eol) in ["\n", "\r\n"].iter().enumerate() {
                let bytes = format!("abc{sep}def{eol}two{eol}");
                let path = d.join(format!("f{i}-{j}.md"));
                std::fs::write(&path, &bytes).unwrap();
                let mut b = Buffer::open(path.clone(), &[]).unwrap();
                assert_eq!(b.line_count(), 3, "{sep:?} {eol:?}");
                assert_eq!(b.line_text(0), format!("abc{sep}def"), "{sep:?} {eol:?}");
                assert_eq!(b.line_text(1), "two", "{sep:?} {eol:?}");
                b.save(policy(), false).unwrap();
                assert_eq!(std::fs::read_to_string(&path).unwrap(), bytes, "{sep:?} {eol:?}");
            }
        }
        std::fs::remove_dir_all(&d).ok();
    }
}

/// How the screen shows the characters that no longer break a line. Here
/// rather than in `render/` because it guards what changing the rope's line
/// metric let through to the renderer; it only reads the drawn frame.
#[cfg(test)]
mod drawn {
    use crate::app::App;
    use crate::config::Config;
    use crate::render::markdown::block::BlockCache;
    use crate::text::cursor::Cursor;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    /// A control character inside a line is drawn as nothing, never sent to
    /// the terminal, and the caret still sits on the character it is on.
    #[test]
    fn control_characters_inside_a_line_draw_as_nothing() {
        for sep in ["\u{85}", "\x0b", "\x0c", "\r", "\x07", "\x1b"] {
            let mut app = App::new(Config::default(), None, None).unwrap();
            app.buffer.insert_exact(Cursor::new(0, 0), &format!("abc{sep}def\n"));
            app.blocks = BlockCache::build(&app.buffer, app.config.markdown.math, app.config.editor.tab_width);
            app.buffer.cursor = Cursor::new(0, 6); // on the `f`
            let mut t = Terminal::new(TestBackend::new(40, 6)).unwrap();
            t.draw(|f| crate::render::frame::render(f, &app)).unwrap();
            let caret = t.get_cursor_position().unwrap();
            let buf = t.backend().buffer();
            let row: Vec<&str> = (0..buf.area.width).map(|x| buf[(x, caret.y)].symbol()).collect();
            assert!(
                !row.iter().any(|s| s.chars().any(char::is_control)),
                "{sep:?} reached the screen: {row:?}"
            );
            assert_eq!(row.concat().trim(), "abcdef", "{sep:?}");
            assert_eq!(row[caret.x as usize], "f", "{sep:?}: the caret is on the f");
        }
    }
}
