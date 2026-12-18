//! Prompt history. Each UTF-8 line in the state directory's history file is
//! Unix nanoseconds, ':' or '/', and the submitted text, separated by tabs.
//! Backslash, tab, LF and CR are written as `\\`, `\t`, `\n` and `\r`.
//! Lists run oldest first. Indices in the overlay are local to the listing.

use super::{App, FlashKind, Help, KeyCode, KeyEvent, KeyModifiers};
use crate::help::{Category, Row};
use std::fs;
use std::io::{self, Read, Write};
use std::sync::{Arc, Mutex};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

const LIMIT: usize = 1000;
// Reject the whole file on overflow, including during merge. Even if it
// grows after open, never overwrite a history we read only in part.
const MAX_FILE: u64 = 4 << 20;
// Two full lists must fit, including timestamps, delimiters and newlines.
const MAX_RECORD: usize = 2048;
const MAX_TEXT: usize = MAX_RECORD - 24;

#[derive(Default)]
pub(super) struct Prompts {
    shared: Arc<Mutex<History>>,
    browsing: Option<(String, usize)>,
}

#[derive(Default, Clone)]
struct History {
    commands: List,
    searches: List,
}

#[derive(Default, Clone)]
struct List(Vec<(u64, String)>);

impl List {
    fn add(&mut self, time: u64, text: &str) {
        if text.is_empty() {
            return;
        }
        if let Some(i) = self.0.iter().position(|(_, s)| s == text) {
            if self.0[i].0 >= time {
                return;
            }
            self.0.remove(i);
        }
        let i = self.0.partition_point(|(t, _)| *t <= time);
        self.0.insert(i, (time, text.into()));
        if self.0.len() > LIMIT {
            self.0.remove(0);
        }
    }
}

fn escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\t', "\\t").replace('\n', "\\n").replace('\r', "\\r")
}

fn unescape(s: &str) -> Option<String> {
    let mut chars = s.chars();
    let mut out = String::new();
    while let Some(c) = chars.next() {
        out.push(match c {
            '\\' => match chars.next()? {
                't' => '\t',
                'n' => '\n',
                'r' => '\r',
                '\\' => '\\',
                _ => return None,
            },
            '\t' | '\r' => return None,
            _ => c,
        });
    }
    Some(out)
}

impl History {
    pub(super) fn load(dir: &Path) -> io::Result<Self> {
        let mut h = Self::default();
        let path = dir.join("history");
        // A pipe or device at this path must never block the editor.
        if fs::symlink_metadata(&path).is_ok_and(|m| !m.is_file()) {
            return Err(io::Error::other("expected a regular history file"));
        }
        let file = match fs::File::open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(h),
            Err(e) => return Err(e),
        };
        let mut data = Vec::new();
        file.take(MAX_FILE + 1).read_to_end(&mut data)?;
        if data.len() as u64 > MAX_FILE {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "history too large"));
        }
        // Process newest first so a file full of tiny records cannot
        // force repeated scans and shifts of a full list.
        let mut records = Vec::new();
        for bytes in data.split(|b| *b == b'\n') {
            if bytes.len() >= MAX_RECORD {
                continue;
            }
            let Ok(line) = std::str::from_utf8(bytes) else { continue };
            let mut fields = line.split('\t');
            let Some(time) = fields.next().and_then(|s| s.parse::<u64>().ok()) else { continue };
            if let (Some(kind @ (":" | "/")), Some(text), None) = (fields.next(), fields.next(), fields.next()) {
                if !text.is_empty() && text.len() <= MAX_TEXT {
                    records.push((time, kind, text));
                }
            }
        }
        records.sort_by_key(|r| r.0);
        let mut seen = std::collections::HashSet::new();
        for (time, kind, text) in records.into_iter().rev() {
            let list = if kind == ":" { &mut h.commands } else { &mut h.searches };
            if list.0.len() < LIMIT && !seen.contains(&(kind, text)) {
                if let Some(decoded) = unescape(text) {
                    seen.insert((kind, text));
                    list.0.push((time, decoded));
                }
            }
        }
        h.commands.0.reverse();
        h.searches.0.reverse();
        Ok(h)
    }

    pub(super) fn save(&self, dir: &Path) -> io::Result<()> {
        self.save_with_sync(dir, fs::File::sync_all)
    }

    fn save_with_sync(&self, dir: &Path, sync: impl FnOnce(&fs::File) -> io::Result<()>) -> io::Result<()> {
        fs::create_dir_all(dir)?;
        // Lock a stable inode across read, merge and rename. File::lock
        // requires Rust 1.89, one release past our MSRV.
        #[cfg(unix)]
        let _lock = {
            use std::os::fd::AsRawFd;
            let file = fs::File::open(dir)?;
            use std::time::{Duration, Instant};
            let start = Instant::now();
            loop {
                // SAFETY: the directory descriptor stays open until save returns.
                if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
                    break;
                }
                let err = io::Error::last_os_error();
                if err.kind() != io::ErrorKind::WouldBlock || start.elapsed() >= Duration::from_secs(1) {
                    return Err(err);
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            file
        };
        let mut disk = Self::load(dir)?;
        let tmp = dir.join(format!(".history.{}.tmp", std::process::id()));
        let mut opts = fs::OpenOptions::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let file = opts.create_new(true).write(true).open(&tmp)?;
        let write = || -> io::Result<()> {
            let mut out = io::BufWriter::new(file);
            for (kind, list, local) in [
                (':', &mut disk.commands, &self.commands),
                ('/', &mut disk.searches, &self.searches),
            ] {
                for (time, text) in &local.0 {
                    list.add(*time, text);
                }
                for (time, text) in &list.0 {
                    writeln!(out, "{time}\t{kind}\t{}", escape(text))?;
                }
            }
            out.flush()?;
            sync(out.get_ref())?;
            fs::rename(&tmp, dir.join("history"))
        };
        let result = write();
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result
    }

    pub(super) fn record(&mut self, search: bool, text: &str) {
        if text.len() > MAX_TEXT || escape(text).len() > MAX_TEXT {
            return;
        }
        let time = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos() as u64;
        let list = if search { &mut self.searches } else { &mut self.commands };
        // Consecutive submissions can share a clock tick.
        let last = list.0.last().map_or(0, |(t, _)| *t);
        list.add(time.max(last.saturating_add(1)), text);
    }
}

impl Prompts {
    pub(super) fn record(&self, search: bool, text: &str) {
        self.shared.lock().unwrap().record(search, text);
    }

    pub(super) fn reset(&mut self) {
        self.browsing = None;
    }

    pub(super) fn recall(&mut self, search: bool, key: KeyEvent, buf: &mut String) -> bool {
        let (older, filter) = match key.code {
            KeyCode::Up | KeyCode::Down => (key.code == KeyCode::Up, true),
            KeyCode::Char(c @ ('p' | 'n')) if key.modifiers == KeyModifiers::CONTROL => (c == 'p', false),
            _ => {
                self.reset();
                return false;
            }
        };
        let h = self.shared.lock().unwrap();
        let entries = if search { &h.searches.0 } else { &h.commands.0 };
        let (draft, at) = self.browsing.get_or_insert_with(|| (buf.clone(), entries.len()));
        let matches = |i: &usize| !filter || entries[*i].1.starts_with(draft.as_str());
        if older {
            if let Some(i) = (0..*at).rev().find(matches) {
                *at = i;
            }
        } else {
            *at = (*at + 1..entries.len()).find(matches).unwrap_or(entries.len());
        }
        buf.clone_from(entries.get(*at).map_or(draft, |(_, s)| s));
        true
    }
}

impl App {
    // Whichever thread owns shutdown takes a snapshot after restoring
    // the terminal. Never hold the history mutex during file I/O.
    pub(crate) fn start_history(&mut self) -> impl Fn() + Clone + Send + 'static {
        let dir = crate::recover::state_dir();
        let initial = History::load(&dir).unwrap_or_default();
        let shared = self.history.shared.clone();
        *shared.lock().unwrap() = initial;
        move || {
            let snapshot = shared.lock().unwrap().clone();
            let _ = snapshot.save(&dir);
        }
    }

    pub(super) fn show_history(&mut self, arg: &str) {
        let shared = self.history.shared.clone();
        let h = shared.lock().unwrap();
        let (name, list) = match arg {
            "" | ":" | "cmd" => ("Command history", &h.commands),
            "/" | "?" | "search" => ("Search history", &h.searches),
            _ => return self.notify("history: expected : or /", FlashKind::Error),
        };
        let mut rows = vec![Row::Title(format!("    #  {name}"), String::new())];
        for (i, (_, text)) in list.0.iter().enumerate() {
            let mark = if i + 1 == list.0.len() { '>' } else { ' ' };
            let mut shown = String::new();
            for c in text.chars() {
                if c.is_control() {
                    shown.extend(c.escape_debug());
                } else {
                    shown.push(c);
                }
            }
            rows.push(Row::Text(format!("{mark}{:4}  {shown}", i + 1)));
        }
        self.help = Some(Help {
            cats: vec![Category { name, rows }],
            cat: 0,
            scroll: 0,
            mark: None,
            query: None,
            typing: None,
            status: None,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::*;
    use KeyCode::*;

    fn type_line(app: &mut App, line: &str, end: KeyCode) {
        for code in line.chars().map(Char).chain([end]) {
            app.on_key(KeyEvent::new(code, KeyModifiers::NONE));
        }
    }

    fn line(app: &App) -> &str {
        match &app.mode {
            Mode::Command(s) | Mode::Search { query: s, .. } => s,
            _ => panic!("expected prompt"),
        }
    }

    #[test]
    fn history_recall_and_listing() {
        let mut a = App::new(Config::default(), None, None).unwrap();
        for s in [":12", ":13", ":12", ": 2 ", "/one", "?two", ":", "/"] {
            type_line(&mut a, s, Enter);
        }
        type_line(&mut a, ":14", Esc);
        type_line(&mut a, ":1", Up);
        assert_eq!(line(&a), "12");
        type_line(&mut a, "", Up);
        assert_eq!(line(&a), "13");
        type_line(&mut a, "", Down);
        assert_eq!(line(&a), "12");
        type_line(&mut a, "", Down);
        assert_eq!(line(&a), "1");
        a.on_key(KeyEvent::new(Char('p'), KeyModifiers::CONTROL));
        assert_eq!(line(&a), " 2 ");
        type_line(&mut a, "", Esc);
        type_line(&mut a, "/three", Esc);
        type_line(&mut a, "?o", Up);
        assert_eq!(line(&a), "one");
        a.on_key(KeyEvent::new(Char('n'), KeyModifiers::CONTROL));
        assert_eq!(line(&a), "two");
        type_line(&mut a, "", Esc);
        type_line(&mut a, "/", Up);
        assert_eq!(line(&a), "two");
        type_line(&mut a, "", Up);
        assert_eq!(line(&a), "one");
        type_line(&mut a, "", Esc);
        type_line(&mut a, ":his", Enter);
        let rows = a.help.as_ref().unwrap().rows();
        assert_eq!(rows.len(), 5);
        assert!(rows[1].plain().ends_with("1  13"));
        assert!(rows[4].plain().ends_with("4  his"));
        for cmd in ["q:history /", "q:hist search"] {
            type_line(&mut a, cmd, Enter);
            let rows = a.help.as_ref().unwrap().rows();
            assert_eq!(rows.len(), 3);
            assert!(rows[2].plain().ends_with("2  two"));
        }
    }

    #[test]
    fn history_completion() {
        let mut a = App::new(Config::default(), None, None).unwrap();
        type_line(&mut a, ":buffers", Enter);
        type_line(&mut a, ":bu", Tab);
        assert_eq!(line(&a), "buffer");
        a.on_key(KeyEvent::new(Char('n'), KeyModifiers::CONTROL));
        assert_eq!(line(&a), "buffers");
        a.on_key(KeyEvent::new(Char('p'), KeyModifiers::CONTROL));
        assert_eq!(line(&a), "buffer");
        type_line(&mut a, "", Up);
        assert_eq!(line(&a), "buffers");
        assert!(a.completion.is_none());
    }

    #[test]
    fn history_merge() {
        let dir = std::env::temp_dir().join(format!("shoin-history-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("history"), b"bad\n1\t:\tgood\n\xff\n2\t/\tbad\\z\n").unwrap();
        let mut a = History::load(&dir).unwrap();
        let mut b = History::load(&dir).unwrap();
        a.commands.add(4, "later");
        b.commands.add(2, "later");
        b.commands.add(3, "early");
        let query = "雪\t\\n\n\r";
        b.searches.add(5, query);
        a.save(&dir).unwrap();
        b.save(&dir).unwrap();
        let mut h = History::load(&dir).unwrap();
        assert_eq!(h.commands.0, [(1, "good".into()), (3, "early".into()), (4, "later".into())]);
        assert_eq!(h.searches.0, [(5, query.into())]);
        for i in 6..1010 {
            h.commands.add(i, &i.to_string());
        }
        assert_eq!(h.commands.0.len(), 1000);
        assert_eq!(h.commands.0[0].0, 10);
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn fixture(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("shoin-{name}-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("history"), "1\t:\told\n").unwrap();
        dir
    }

    #[test]
    fn oversized_history_is_untouched() {
        let dir = fixture("oversized");
        let path = dir.join("history");
        fs::OpenOptions::new().write(true).open(&path).unwrap().set_len(64 << 20).unwrap();
        let load = History::load(&dir);
        let save = History::default().save(&dir);
        assert!(load.is_err() && save.is_err());
        assert_eq!(fs::metadata(path).unwrap().len(), 64 << 20);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn giant_record_does_not_hide_next_line() {
        let dir = fixture("giant");
        fs::write(dir.join("history"), format!("1\t:\t{}\n2\t:\tok\n", "a".repeat(1 << 20))).unwrap();
        let h = History::load(&dir).unwrap();
        assert_eq!(h.commands.0.len(), 1);
        assert_eq!(h.commands.0[0].1, "ok");
        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn held_lock_abandons_save() {
        use std::os::fd::AsRawFd;
        use std::time::Duration;
        let dir = fixture("locked");
        let lock = fs::File::open(&dir).unwrap();
        // SAFETY: lock owns this descriptor until dropped below.
        assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) }, 0);
        let path = dir.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut h = History::default();
            h.record(false, "new");
            let _ = tx.send(h.save(&path));
        });
        let result = rx.recv_timeout(Duration::from_secs(3));
        drop(lock);
        assert_eq!(result.unwrap().unwrap_err().kind(), io::ErrorKind::WouldBlock);
        assert_eq!(fs::read_to_string(dir.join("history")).unwrap(), "1\t:\told\n");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn escaped_size_limits_submissions() {
        let dir = fixture("escaped");
        let mut h = History::default();
        let boundary = "\n".repeat(MAX_TEXT / 2);
        h.record(true, &boundary);
        h.record(true, &format!("{boundary}x"));
        h.save(&dir).unwrap();
        let saved = History::load(&dir).unwrap();
        assert_eq!(saved.searches.0.len(), 1);
        assert_eq!(saved.searches.0[0].1, boundary);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn failed_sync_preserves_original() {
        let dir = fixture("sync");
        let mut h = History::default();
        h.record(false, "new");
        let result = h.save_with_sync(&dir, |_| Err(io::Error::other("writeback failed")));
        assert!(result.is_err());
        assert_eq!(fs::read_to_string(dir.join("history")).unwrap(), "1\t:\told\n");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(dir).unwrap();
    }
}
