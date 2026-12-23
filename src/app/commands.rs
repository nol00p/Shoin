use super::*;
pub(crate) use crate::values::{
    export_justifies, ALIGN_VALUES, EMBED_VALUES, EXPORT_VALUES, FOCUS_VALUES, JUSTIFY_WORDS, NUMBER_VALUES, ON_WORDS,
    OPTIONS, REVEAL_VALUES, TOGGLE_VALUES,
};
use crate::config::schema::MAX_TAB_WIDTH;

/// Every `:` command: its name, and the other (mostly shorter) names it
/// answers to. `run_command` reads names through this table and Tab completes
/// the first column, so a command missing here can be neither run nor
/// completed.
///
/// Vim's abbreviations are here so muscle memory lands: `:u`, `:un`, `:und`,
/// and `:red`. Not `:r` or `:re` — `:r` is `:read` in vim, and taking it for
/// undo here would train the wrong reflex against every other editor.
pub(crate) const COMMANDS: &[(&str, &[&str])] = &[
    ("align", &[]),
    ("bdelete", &["bd"]),
    ("bnext", &["bn"]),
    ("bprevious", &["bp", "bprev"]),
    ("buffer", &["b"]),
    ("buffers", &["ls"]),
    ("close", &["clo"]),
    ("copy", &["co", "cop", "t"]),
    ("delete", &["d", "de", "del"]),
    ("diff", &["diffsplit"]),
    ("edit", &["e"]),
    ("embed", &[]),
    ("export", &[]),
    ("fixlist", &[]),
    ("focus", &[]),
    ("help", &["h"]),
    ("history", &["his", "hist", "histo", "histor"]),
    ("move", &["m", "mo", "mov"]),
    ("number", &["nu"]),
    ("only", &["on"]),
    ("q", &[]),
    ("qall", &["qa", "Q"]),
    ("redo", &["red"]),
    ("reload", &[]),
    ("revert", &[]),
    ("saveas", &["sav"]),
    ("set", &[]),
    ("split", &["sp"]),
    ("substitute", &["s", "su"]),
    ("typewriter", &["tw"]),
    ("undo", &["u", "un", "und"]),
    ("view", &[]),
    ("vsplit", &["vs", "vsp"]),
    ("wq", &[]),
    ("wqa", &["wqall", "xa", "xall"]),
    ("write", &["w"]),
    ("x", &[]),
    ("yank", &["y", "ya", "yan"]),
    ("zen", &[]),
];

/// The commands whose argument is a path, by their name in `COMMANDS`.
pub(crate) const PATH_COMMANDS: &[&str] = &["edit", "saveas", "wq", "write", "x"];

/// The values a `:set` option takes, by its name in `OPTIONS`: on and off
/// for a toggle, the named choices for the rest. A number has none to list.
pub(crate) fn option_values(option: &str) -> &'static [&'static str] {
    match option {
        "focus" => FOCUS_VALUES,
        "align" => ALIGN_VALUES,
        "embed" => EMBED_VALUES,
        "numbers" => NUMBER_VALUES,
        "reveal" => REVEAL_VALUES,
        "autoreload" | "autosave" | "clipboard" | "code_syntax" | "conceal" | "hints" | "mouse" | "typewriter" => {
            TOGGLE_VALUES
        }
        _ => &[],
    }
}

/// The values a command's argument takes, by its name in `COMMANDS`, for
/// the commands that take one word from a fixed list. `:export` takes two
/// (`EXPORT_VALUES`, `JUSTIFY_WORDS`) and completes them on its own.
pub(crate) fn command_values(command: &str) -> &'static [&'static str] {
    match command {
        "focus" => FOCUS_VALUES,
        "align" => ALIGN_VALUES,
        "embed" => EMBED_VALUES,
        "number" => NUMBER_VALUES,
        "history" => &[":", "/", "cmd", "search"],
        _ => &[],
    }
}

/// The options that take a number, which `option_values` has no list for.
#[cfg(test)]
pub(crate) const NUMBER_OPTIONS: &[&str] = &["autosave_interval", "line_spacing", "measure", "tab_width"];

/// The window and buffer commands of `COMMANDS`. Each ends the command under
/// way, as their keys do (`App::end_recording`), whether or not it went
/// anywhere, so none is ever the change `.` repeats. A new command that
/// opens, closes or switches a buffer or pane goes here too.
pub(crate) const WINDOW_COMMANDS: &[&str] = &[
    "q", "qall", "wq", "wqa", "x",
    "split", "vsplit", "close", "only", "bnext", "bprevious", "buffer", "bdelete", "edit",
];

/// A typed name's entry in `table`, by its name or one of its other names.
pub(crate) fn canonical(table: &[(&'static str, &[&str])], typed: &str) -> Option<&'static str> {
    table
        .iter()
        .find(|(name, other)| *name == typed || other.contains(&typed))
        .map(|(name, _)| *name)
}

// An atomic rename can replace a read-only file in a writable directory.
// Require an explicit force before doing that on exit.
fn save_on_exit(buffer: &mut Buffer, policy: crate::fs::save::SavePolicy, force: bool) -> Result<()> {
    if !force && buffer.path.as_ref().is_some_and(|p| p.metadata().is_ok_and(|m| m.permissions().readonly())) {
        anyhow::bail!("{} is read-only", buffer.display_name());
    }
    buffer.save(policy, force)
}

impl App {
    pub(crate) fn run_command(&mut self, cmd: &str) {
        let cmd = cmd.trim_start();
        if cmd.is_empty() {
            return;
        }
        // `:42`, `:$`, `:.+3`, `:'<,'>`: a range alone goes to its last
        // line, as `42G` and `G` do, through the same motion so a fold
        // opens, a block shows its source, read-only mode puts the line on
        // top and the column is kept exactly as the keys do.
        let (range, rest) = range::parse(cmd);
        if let Some((args, repeat)) = substitute::command(rest) {
            return self.run_substitute(range, args, repeat);
        }
        let cmd = cmd.trim_end();
        let rest = rest.trim_end();
        if let (Some(r), "") = (range, rest) {
            return self.jump_to_range(r);
        }
        match range::line_command(rest) {
            Ok(Some(c)) => return self.run_line_command(range, c),
            Err(e) => return self.notify(e, FlashKind::Error),
            Ok(None) => {}
        }
        if range.is_some() {
            return self.ranged_command(range, rest, cmd);
        }
        let (name, arg) = match cmd.split_once(char::is_whitespace) {
            Some((n, a)) => (n, a.trim()),
            None => (cmd, ""),
        };
        // NOT a forced `:e`: this editor spends `:e!` on the config. A command
        // that re-reads the file needs its own name (`:revert`) rather than a
        // second meaning for one that is taken.
        if name == "e!" {
            return self.reload_config();
        }
        // `!` is "I know what I'm doing": past the external-modification
        // guard for a write, past unsaved changes for a quit. Only the
        // commands below that take it accept it.
        let (base, bang) = match name.strip_suffix('!') {
            Some(b) => (b, true),
            None => (name, false),
        };
        let Some(command) = canonical(COMMANDS, base) else {
            return self.notify(format!("not a command: {name}"), FlashKind::Error);
        };

        match (command, bang) {
            ("write", force) => {
                self.write(if arg.is_empty() { None } else { Some(arg) }, force);
            }
            // `:saveas` switches the buffer to the new file; `:w <path>` only
            // writes a copy there.
            ("saveas", force) => {
                if arg.is_empty() {
                    self.notify("usage: :saveas <path>", FlashKind::Error);
                } else {
                    self.save_as(arg, force);
                }
            }
            ("q", force) => self.try_quit(force),
            // Capital Q leaves outright — the whole session, every buffer.
            // `qa`/`qall` are vim's spelling of the same thing.
            ("qall", force) => self.quit_all(force),
            ("split", false) => self.split_pane(false),
            ("vsplit", false) => self.split_pane(true),
            ("close", false) => {
                if !self.close_pane() {
                    self.notify("last pane — :q to quit", FlashKind::Info);
                }
            }
            ("only", false) => self.only_pane(),
            ("view", false) => self.set_view(!self.view),
            ("bnext", false) => self.cycle_buffer(true),
            ("bprevious", false) => self.cycle_buffer(false),
            ("buffer", false) => {
                if arg.is_empty() {
                    self.notify(self.buffer_list(), FlashKind::Info);
                } else {
                    self.switch_by_name(arg);
                }
            }
            ("buffers", false) => self.notify(self.buffer_list(), FlashKind::Info),
            ("bdelete", force) => self.close_buffer(force),
            ("edit", false) => {
                if arg.is_empty() {
                    self.notify("usage: :e <path>", FlashKind::Error);
                } else {
                    self.open_file(self.typed_path(arg));
                }
            }
            ("wq" | "x", force) => self.write_quit(arg, force, command == "x"),
            ("wqa", force) if arg.is_empty() => self.write_quit_all(force),
            ("wqa", _) => self.notify("usage: :wqa[!]", FlashKind::Error),
            ("undo", false) => self.undo_or_warn(),
            ("redo", false) => self.redo_or_warn(),
            ("reload", false) => self.reload_config(),
            ("diff", false) => self.open_diff(),
            ("revert", force) => self.revert(force),
            ("help", false) => self.open_help(arg),
            ("history", false) => self.show_history(arg),
            ("focus", false) => {
                let mode = if arg.is_empty() {
                    Some(self.focus.next())
                } else {
                    FocusMode::parse(arg)
                };
                match mode {
                    Some(m) => self.set_focus(m),
                    None => self.notify(
                        format!("focus: {}, not {arg:?}", FOCUS_VALUES.join(" · ")),
                        FlashKind::Error,
                    ),
                }
            }
            ("typewriter", false) => {
                self.config.layout.typewriter = !self.config.layout.typewriter;
                let on = if self.config.layout.typewriter { "on" } else { "off" };
                self.notify(format!("typewriter {on}"), FlashKind::Info);
            }
            ("number", false) => self.set_numbers(arg),
            ("align", false) => self.set_align(arg),
            ("export", false) => self.open_export(arg),
            ("embed", false) => self.set_embed_mode(arg),
            ("set", false) => self.set_option(arg),
            ("zen", false) => self.apply_action(Action::ToggleZen),
            // Through `run`, so read-only mode refuses it like any edit.
            ("fixlist", false) => self.run(Command::bare(Action::FixList)),
            _ => self.notify(format!("not a command: {name}"), FlashKind::Error),
        }
        if WINDOW_COMMANDS.contains(&command) {
            self.end_recording();
        }
    }

    /// A command other than the line commands, after a range: `:fixlist`
    /// and `:w path` take one; any other is not a command with it.
    fn ranged_command(&mut self, range: Option<range::Range>, rest: &str, cmd: &str) {
        let (name, arg) = match rest.split_once(char::is_whitespace) {
            Some((n, a)) => (n, a.trim()),
            None => (rest, ""),
        };
        let (base, bang) = match name.strip_suffix('!') {
            Some(b) => (b, true),
            None => (name, false),
        };
        match canonical(COMMANDS, base) {
            Some("fixlist") if !bang && arg.is_empty() => {
                if self.refuse_read_only() {
                    return;
                }
                if let Some(lines) = self.range_span(range, None) {
                    self.fix_list_in(Some(lines));
                    self.end_recording();
                }
            }
            Some("write") => {
                if let Some((a, b)) = self.range_span(range, None) {
                    self.write_range(a, b, arg, bang);
                }
            }
            _ => self.notify(format!("not a command: {cmd}"), FlashKind::Error),
        }
    }

    /// `:embed [off|short|long|full]` — how much of an embed to expand.
    ///
    /// With no argument it TOGGLES, and turning it back on returns to whichever
    /// mode was last chosen: someone reading in `full` who glances at the raw
    /// source expects `:embed` twice to put them back where they were.
    fn set_embed_mode(&mut self, arg: &str) {
        use crate::transclude::Mode;
        let next = if arg.trim().is_empty() {
            if self.embed_mode.is_on() {
                Mode::Off
            } else {
                self.last_embed_mode
            }
        } else {
            match Mode::parse(arg) {
                Some(m) => m,
                None => {
                    return self.notify(
                        format!("embed: {}, not {arg:?}", EMBED_VALUES.join(" · ")),
                        FlashKind::Error,
                    )
                }
            }
        };
        if next.is_on() {
            self.last_embed_mode = next;
        }
        self.embed_mode = next;
        self.notify(format!("embed {}", next.name()), FlashKind::Info);
    }

    /// `:number [relative|absolute]` — the line-number gutter.
    ///
    /// With no argument it TOGGLES, and turning it back on returns to whichever
    /// mode was last chosen: someone who switched to `relative` for a `5dj`
    /// expects `:number` twice to put them back in `relative`, not to default
    /// to `absolute`.
    pub(super) fn set_numbers(&mut self, arg: &str) {
        let next = if arg.trim().is_empty() {
            if self.numbers.is_on() {
                NumberMode::Off
            } else {
                self.last_numbers
            }
        } else {
            match NumberMode::parse(arg) {
                Some(m) => m,
                None => {
                    return self.notify(
                        format!("number: {}, not {arg:?}", NUMBER_VALUES.join(" · ")),
                        FlashKind::Error,
                    )
                }
            }
        };
        if next.is_on() {
            self.last_numbers = next;
        }
        self.numbers = next;
        self.notify(format!("number: {}", next.label()), FlashKind::Info);
    }

    /// `:align [left|center|right|justified]` — how each row of text sits
    /// within the writing column. Column placement itself
    /// (`layout.align`, `center | left`) is untouched by this.
    ///
    /// With no argument it CYCLES left → center → right → justified → left,
    /// same shape as `:focus`: there is no single "off" state to toggle back
    /// to, so cycling is the only motion that reaches every value from a key
    /// press alone.
    pub(super) fn set_align(&mut self, arg: &str) {
        let next = if arg.trim().is_empty() {
            self.text_align.next()
        } else {
            match TextAlign::parse(arg) {
                Some(a) => a,
                None => {
                    return self.notify(
                        format!("align: {}, not {arg:?}", ALIGN_VALUES.join(" · ")),
                        FlashKind::Error,
                    )
                }
            }
        };
        self.text_align = next;
        self.notify(format!("align: {}", next.label()), FlashKind::Info);
    }

    /// `:set <key> [on|off]` or `:set <key>=<value>` — toggle when no value.
    ///
    /// A NUMERIC option reports its current value instead of toggling when no
    /// value is given, since there is nothing to flip. The render cache keys its
    /// entries on the measure, so changing it re-wraps on the next frame with no
    /// help from here.
    pub(super) fn set_option(&mut self, arg: &str) {
        let (key, val) = match arg.split_once(['=', ' ', '\t']) {
            Some((k, v)) => (k.trim(), v.trim()),
            None => (arg.trim(), ""),
        };
        let Some(option) = canonical(OPTIONS, key) else {
            return self.notify(format!("unknown option: {key}"), FlashKind::Error);
        };
        let resolve = |v: &str, cur: bool| match v {
            "" => !cur,
            v => ON_WORDS.contains(&v),
        };
        match option {
            // The text measure — `layout.measure` in the config file, and the
            // one setting a writer wants to try on rather than commit to.
            "measure" => {
                let cur = self.config.layout.measure;
                if val.is_empty() {
                    return self.notify(format!("measure={cur}"), FlashKind::Info);
                }
                let Ok(n) = val.parse::<u16>() else {
                    return self.notify(format!("measure: {val:?} is not a number"), FlashKind::Error);
                };
                if n < MIN_MEASURE {
                    return self.notify(
                        format!("measure: {MIN_MEASURE} columns is the minimum"),
                        FlashKind::Error,
                    );
                }
                self.config.layout.measure = n;
                return self.notify(format!("measure={n}"), FlashKind::Info);
            }
            // Line height on a grid that has none: blank rows after each line.
            // Numeric, so like `measure` it reports rather than toggles.
            "line_spacing" => {
                let cur = self.config.layout.line_spacing;
                if val.is_empty() {
                    return self.notify(format!("line_spacing={cur}"), FlashKind::Info);
                }
                let Ok(n) = val.parse::<u16>() else {
                    return self.notify(
                        format!("line_spacing: {val:?} is not a number"),
                        FlashKind::Error,
                    );
                };
                self.config.layout.line_spacing = n.min(crate::render::layout::MAX_LINE_SPACING);
                let set = self.config.layout.line_spacing;
                return self.notify(format!("line_spacing={set}"), FlashKind::Info);
            }
            // How many columns a tab counts: the indent unit of `>`, how deep
            // a tab-indented list item is, and the cells a tab is drawn as.
            // `refresh_blocks` sees the block caches no longer match and
            // reclassifies every document; the render cache's style key holds
            // `tab_width`, so every line is re-measured and re-wrapped too.
            "tab_width" => {
                let cur = self.config.editor.tab_width;
                if val.is_empty() {
                    return self.notify(format!("tab_width={cur}"), FlashKind::Info);
                }
                let Ok(n) = val.parse::<usize>() else {
                    return self.notify(format!("tab_width: {val:?} is not a number"), FlashKind::Error);
                };
                if !(1..=MAX_TAB_WIDTH).contains(&n) {
                    return self.notify(format!("tab_width: 1 to {MAX_TAB_WIDTH}"), FlashKind::Error);
                }
                self.config.editor.tab_width = n;
                return self.notify(format!("tab_width={n}"), FlashKind::Info);
            }
            // Reports on/off rather than falling through to the generic
            // "set autosave", which for a toggle says everything except which
            // way it went — and this is a toggle that writes files.
            "autosave" => {
                let on = resolve(val, self.config.editor.autosave);
                self.config.editor.autosave = on;
                self.arm_autosave();
                let every = crate::fs::save::Autosave::from_config(&self.config.editor)
                    .every
                    .minutes();
                return match on {
                    true => self.notify(format!("autosave on · every {every} min"), FlashKind::Info),
                    false => self.notify("autosave off", FlashKind::Info),
                };
            }
            "autoreload" => {
                let on = resolve(val, self.config.editor.autoreload);
                self.config.editor.autoreload = on;
                return match on {
                    true => self.notify("autoreload on", FlashKind::Info),
                    // Leave any standing conflict flag alone: the files really
                    // did diverge, and turning the watcher off does not undo it.
                    false => self.notify("autoreload off", FlashKind::Info),
                };
            }
            "clipboard" => {
                let on = resolve(val, self.config.editor.clipboard);
                self.config.editor.clipboard = on;
                return match on {
                    true => self.notify("clipboard on · y d p use the system clipboard", FlashKind::Info),
                    false => self.notify("clipboard off · \"+y \"+p still reach it", FlashKind::Info),
                };
            }
            // Minutes, so it reports rather than toggles — like `measure`.
            // Setting it does NOT turn autosave on: the interval is a
            // preference, switching it on is a decision.
            "autosave_interval" => {
                use crate::fs::save::AutosaveInterval;
                let cur = self.config.editor.autosave_interval;
                if val.is_empty() {
                    return self.notify(format!("autosave_interval={cur}"), FlashKind::Info);
                }
                let n = val.parse::<u8>().ok().and_then(AutosaveInterval::parse);
                let Some(n) = n else {
                    return self.notify(
                        format!(
                            "autosave_interval: {} to {} minutes, not {val:?}",
                            AutosaveInterval::MIN,
                            AutosaveInterval::MAX
                        ),
                        FlashKind::Error,
                    );
                };
                self.config.editor.autosave_interval = n.minutes();
                self.arm_autosave();
                return self.notify(
                    format!("autosave_interval={}", n.minutes()),
                    FlashKind::Info,
                );
            }
            "code_syntax" => {
                self.config.markdown.code_syntax = resolve(val, self.config.markdown.code_syntax);
            }
            // The hint bar. Says which way it went: turned off, the row just
            // goes quiet, which would look like nothing happened.
            "hints" => {
                let on = resolve(val, self.config.hints.enabled);
                self.config.hints.enabled = on;
                let msg = if on { "hints on" } else { "hints off · [hints] enabled = false keeps it off" };
                return self.notify(msg, FlashKind::Info);
            }
            "typewriter" => {
                self.config.layout.typewriter = resolve(val, self.config.layout.typewriter);
            }
            "conceal" => {
                self.config.layout.conceal = resolve(val, self.config.layout.conceal);
            }
            // When the cursor's line shows its source. With no value, the
            // other of the two.
            "reveal" => {
                use super::Reveal;
                let next = match val {
                    "" if self.reveal() == Reveal::Insert => Some(Reveal::Cursor),
                    "" => Some(Reveal::Insert),
                    v => Reveal::parse(v),
                };
                let Some(next) = next else {
                    return self.notify(
                        format!("reveal: {}, not {val:?}", REVEAL_VALUES.join(" · ")),
                        FlashKind::Error,
                    );
                };
                self.config.layout.reveal = next.label().into();
                return self.notify(format!("reveal={}", next.label()), FlashKind::Info);
            }
            "embed" => return self.set_embed_mode(val),
            "numbers" => return self.set_numbers(val),
            "align" => return self.set_align(val),
            "mouse" => {
                self.config.input.mouse = resolve(val, self.config.input.mouse);
                self.set_mouse_capture(self.config.input.mouse);
            }
            "focus" => {
                let mode = if val.is_empty() {
                    Some(self.focus.next())
                } else {
                    FocusMode::parse(val)
                };
                match mode {
                    Some(m) => self.set_focus(m),
                    None => self.notify(
                        format!("focus: {}, not {val:?}", FOCUS_VALUES.join(" · ")),
                        FlashKind::Error,
                    ),
                }
                return;
            }
            // Every name in `OPTIONS` has an arm above.
            _ => return,
        }
        self.notify(format!("set {key}"), FlashKind::Info);
    }

    /// A path always saves under that name. Without one, only `:wq`
    /// writes a clean buffer. Force applies to the write, never the quit.
    fn write_quit(&mut self, arg: &str, force: bool, exit: bool) {
        let saved = if !arg.is_empty() {
            self.save_as(arg, force)
        } else if !exit {
            self.write(None, force)
        } else if !self.buffer.modified {
            true
        } else {
            if !force && self.refuse_read_only() {
                return;
            }
            let policy = crate::fs::save::SavePolicy::from_config(&self.config.editor);
            let result = save_on_exit(&mut self.buffer, policy, force);
            self.after_write(result)
        };
        if !saved || (exit && self.close_pane()) {
            return;
        }
        self.try_quit(false);
    }

    /// Like Neovim, keep trying after a failed write. Leave every pane and
    /// buffer in place on failure, including the ones already saved.
    fn write_quit_all(&mut self, force: bool) {
        if !force && self.docs.iter().any(|d| d.buffer.modified) && self.refuse_read_only() {
            return;
        }
        let policy = crate::fs::save::SavePolicy::from_config(&self.config.editor);
        let mut failure = None;
        for doc in &mut self.docs {
            if !doc.buffer.modified {
                continue;
            }
            if let Err(e) = save_on_exit(&mut doc.buffer, policy, force) {
                failure.get_or_insert_with(|| e.to_string());
            }
        }
        self.claim_save_revisions();
        self.disk_changed();
        self.arm_autosave();
        if let Some(message) = failure {
            self.notify(message, FlashKind::Error);
        } else {
            self.quit_all(false);
        }
    }

    /// `:w`. True when the file was written.
    ///
    /// `:w <path>` on a buffer that already has a file writes a COPY and keeps
    /// editing the original, as vim does: `:w backup.md` is a checkpoint, not
    /// a move. An unnamed buffer takes the name instead, which is how it gets
    /// one (`:saveas` switches a named buffer).
    pub(super) fn write(&mut self, path: Option<&str>, force: bool) -> bool {
        if let Some(typed) = path {
            if self.buffer.path.is_none() {
                return self.save_as(typed, force);
            }
            let p = self.typed_path(typed);
            if !self.buffer.writes_own_file(&p) {
                return self.write_copy(&p, force);
            }
        }
        let policy = crate::fs::save::SavePolicy::from_config(&self.config.editor);
        let result = self.buffer.save(policy, force);
        self.after_write(result)
    }

    /// `:saveas <path>`, and `:w <path>` on an unnamed buffer: write there and
    /// make it this buffer's file, styled by its new extension.
    fn save_as(&mut self, typed: &str, force: bool) -> bool {
        let p = self.typed_path(typed);
        // A file is edited in ONE buffer (`open_file` holds to that); taking
        // over another buffer's file would leave two copies racing to save.
        let current = self.current();
        if self.docs.iter().enumerate().any(|(i, d)| i != current && d.buffer.writes_own_file(&p)) {
            self.notify(format!("{} is open in another buffer", self.shown(&p)), FlashKind::Error);
            return false;
        }
        let policy = crate::fs::save::SavePolicy::from_config(&self.config.editor);
        let result = self.buffer.save_as(p.clone(), policy, force);
        if result.is_ok() {
            let exts = &self.config.markdown.plain_text_extensions;
            self.buffer.syntax = crate::fs::open::syntax_for(&p, exts);
        }
        self.after_write(result)
    }

    /// `:w <path>` from a buffer with its own file: the text goes to `path`,
    /// and the buffer stays what it was.
    fn write_copy(&mut self, path: &Path, force: bool) -> bool {
        let policy = crate::fs::save::SavePolicy::from_config(&self.config.editor);
        match self.buffer.write_copy(path, policy, force) {
            Ok(()) => {
                self.disk_changed();
                let mine = self.buffer.display_name();
                self.notify(
                    format!("{} written (still editing {mine})", self.shown(path)),
                    FlashKind::Info,
                );
                true
            }
            Err(e) => {
                self.notify(format!("{e}"), FlashKind::Error);
                false
            }
        }
    }

    /// Report a write of this buffer's own file.
    fn after_write(&mut self, result: anyhow::Result<()>) -> bool {
        match result {
            Ok(()) => {
                self.claim_save_revisions();
                self.disk_changed();
                let name = self.buffer.display_name();
                let words = self.buffer.word_count();
                self.notify(format!("{name} written · {words} words"), FlashKind::Info);
                // The clock starts from the last write, not from startup.
                self.arm_autosave();
                true
            }
            Err(e) => {
                self.notify(format!("{e}"), FlashKind::Error);
                false
            }
        }
    }
}
