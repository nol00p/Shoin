//! Prompt history. Each UTF-8 line in the state directory's history file is
//! Unix nanoseconds, ':' or '/', and the submitted text, separated by tabs.
//! Backslash, tab, LF and CR are written as `\\`, `\t`, `\n` and `\r`.
//! Lists run oldest first. Indices in the overlay are local to the listing.

use super::{App, FlashKind, Help, KeyCode, KeyEvent, KeyModifiers};
use crate::help::{Category, Row};
use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

const LIMIT: usize = 1000;

#[derive(Default)]
pub(super) struct History {
    commands: List,
    searches: List,
    browsing: Option<(String, usize)>,
}

#[derive(Default)]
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
        let data = match fs::read(path) {
            Ok(data) => data,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(h),
            Err(e) => return Err(e),
        };
        for bytes in data.split(|b| *b == b'\n') {
            let Ok(line) = std::str::from_utf8(bytes) else { continue };
            let mut fields = line.split('\t');
            let Some(time) = fields.next().and_then(|s| s.parse().ok()) else { continue };
            let list = match fields.next() {
                Some(":") => &mut h.commands,
                Some("/") => &mut h.searches,
                _ => continue,
            };
            if let (Some(text), None) = (fields.next().and_then(unescape), fields.next()) {
                list.add(time, &text);
            }
        }
        Ok(h)
    }

    pub(super) fn save(&self, dir: &Path) -> io::Result<()> {
        fs::create_dir_all(dir)?;
        // Lock a stable inode across read, merge and rename. File::lock
        // requires Rust 1.89, one release past our MSRV.
        #[cfg(unix)]
        let _lock = {
            use std::os::fd::AsRawFd;
            let file = fs::File::open(dir)?;
            // SAFETY: the directory descriptor stays open until save returns.
            if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } != 0 {
                return Err(io::Error::last_os_error());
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
            fs::rename(&tmp, dir.join("history"))
        };
        let result = write();
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result
    }

    pub(super) fn record(&mut self, search: bool, text: &str) {
        let time = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos() as u64;
        let list = if search { &mut self.searches } else { &mut self.commands };
        // Consecutive submissions can share a clock tick.
        let last = list.0.last().map_or(0, |(t, _)| *t);
        list.add(time.max(last.saturating_add(1)), text);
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
        let entries = if search { &self.searches.0 } else { &self.commands.0 };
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
    pub(super) fn show_history(&mut self, arg: &str) {
        let (name, list) = match arg {
            "" | ":" | "cmd" => ("Command history", &self.history.commands),
            "/" | "?" | "search" => ("Search history", &self.history.searches),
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
}
