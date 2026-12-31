//! The operator-pending state machine.
//!
//! Normal-mode input accumulates as:
//!
//! ```text
//! register? · count₁? · (operator · count₂? · motion|object) | action
//! ```
//!
//! Every keypress either EXTENDS the pending state, RESOLVES it into a
//! `Command`, or INVALIDATES it. `partial` additionally handles multi-key
//! sequences — the user keymap's own (`<leader>ff`) and the built-in prefixes
//! (`gg`, `gb`, `<C-w>l`) through the same path.
//!
//! This machine holds NO editor state: it never sees the buffer, so what it
//! emits is always a complete command for `app` to run. That is the whole point
//! of the split — every panel and mode `app` grows from here adds no key
//! handling to it.


use super::action::{Action, Operator, Target};
use super::bindings::{self, Command, Verb};
use super::keymap::{Keymap, Lookup};

/// The most times a command repeats. A larger count is a typo or a sat-on
/// key, and every count-driven loop and allocation stays bounded by this.
/// Counts before and after an operator multiply, and the product is capped
/// the same way. A count that is a line number (`150000G`) is not a repeat
/// and is not capped.
pub const MAX_COUNT: usize = 99_999;

/// Which mode's grammar to resolve against.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Table {
    Normal,
    Rendered,
    Visual,
}

impl Table {
    fn name(self) -> &'static str {
        match self {
            Table::Normal | Table::Rendered => "normal",
            Table::Visual => "visual",
        }
    }

    fn is_visual(self) -> bool {
        matches!(self, Table::Visual)
    }
}

/// A key the machine owes an argument to before it can resolve.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Awaiting {
    /// After `f`/`F`/`t`/`T` — the character to seek.
    FindChar { forward: bool, till: bool },
    /// After `r` — the replacement character.
    ReplaceChar,
    /// After `i`/`a` — the object's key.
    Object { around: bool },
    /// After `"` — the register name.
    Register,
    /// After a built-in prefix key (`g`, `z`, `<C-w>`).
    Prefix(char),
}

#[derive(Default)]
pub struct Pending {
    /// The count typed for the motion (or for a bare action).
    pub count: Option<usize>,
    /// The count typed BEFORE an operator. vim multiplies the two.
    pub op_count: Option<usize>,
    pub operator: Option<Operator>,
    /// The key that set `operator`, so pressing it again is the doubled
    /// linewise form (`dd`, `guu`) whatever that key happens to be bound to.
    op_key: Option<Key>,
    pub register: Option<char>,
    /// Keys typed so far that have not yet resolved to a binding.
    pub partial: Vec<Key>,
    awaiting: Option<Awaiting>,
    /// The key currently being fed, so a verb can know what pressed it.
    last_key: Option<Key>,
}

/// A normalized key. Config strings like `<C-s>` parse into this.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Key {
    pub code: KeyCode,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

impl Key {
    /// Normalize a crossterm key event into a `Key`, or `None` for events we do
    /// not bind (modifier-only presses, media keys, …). A `Shift`+letter is
    /// folded into the uppercase char, so `shift` is only set for named keys.
    pub fn from_event(ev: ratatui::crossterm::event::KeyEvent) -> Option<Key> {
        use ratatui::crossterm::event::{KeyCode as Ct, KeyModifiers};
        let code = match ev.code {
            Ct::Char(c) => KeyCode::Char(c),
            Ct::Enter => KeyCode::Enter,
            Ct::Esc => KeyCode::Esc,
            // Shift-Tab arrives as its own key; folded back to Tab + Shift so
            // a config's `<S-Tab>` names it.
            Ct::Tab | Ct::BackTab => KeyCode::Tab,
            Ct::Backspace => KeyCode::Backspace,
            Ct::Delete => KeyCode::Delete,
            Ct::Up => KeyCode::Up,
            Ct::Down => KeyCode::Down,
            Ct::Left => KeyCode::Left,
            Ct::Right => KeyCode::Right,
            Ct::Home => KeyCode::Home,
            Ct::End => KeyCode::End,
            Ct::PageUp => KeyCode::PageUp,
            Ct::PageDown => KeyCode::PageDown,
            Ct::F(n) => KeyCode::F(n),
            _ => return None,
        };
        let m = ev.modifiers;
        Some(Key {
            code,
            ctrl: m.contains(KeyModifiers::CONTROL),
            alt: m.contains(KeyModifiers::ALT),
            // A letter already carries its case; only flag Shift for named keys.
            shift: (m.contains(KeyModifiers::SHIFT) && !matches!(code, KeyCode::Char(_)))
                || ev.code == Ct::BackTab,
        })
    }

    pub const fn char(c: char) -> Key {
        Key {
            code: KeyCode::Char(c),
            ctrl: false,
            alt: false,
            shift: false,
        }
    }

    /// The character this key types, if it is a plain one.
    fn as_char(&self) -> Option<char> {
        match self.code {
            KeyCode::Char(c) if !self.ctrl && !self.alt => Some(c),
            _ => None,
        }
    }

    /// The character this key stands for after `f` or `r`, as Neovim
    /// reads it there: a plain character, or a tab for the Tab key (and
    /// `Ctrl-i`, which a terminal sends as Tab). `Shift-Tab` is none.
    fn literal(&self) -> Option<char> {
        match self.code {
            KeyCode::Tab if !self.ctrl && !self.alt && !self.shift => Some('\t'),
            KeyCode::Char('i') if self.ctrl && !self.alt => Some('\t'),
            _ => self.as_char(),
        }
    }

    /// The character to replace with after `r`: [`Key::literal`], or a
    /// line break for Enter (`Ctrl-m` and `Ctrl-j` too), which splits the
    /// line as Neovim's `r<CR>` does.
    fn replacement(&self) -> Option<char> {
        match self.code {
            KeyCode::Enter if !self.ctrl && !self.alt => Some('\n'),
            KeyCode::Char('m' | 'j') if self.ctrl && !self.alt => Some('\n'),
            _ => self.literal(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum KeyCode {
    Char(char),
    Enter,
    Esc,
    Tab,
    Backspace,
    Delete,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    F(u8),
}

pub enum Resolution {
    /// Keep collecting — the sequence is a valid prefix, or a count is growing.
    Pending,
    /// Run this, then reset.
    Command(Command),
    /// Nothing matches. Reset; the key is spent.
    Invalid,
}

impl Pending {
    pub fn reset(&mut self) {
        *self = Pending::default();
    }

    /// A clean state with no half-typed command — a command boundary, which is
    /// what dot-recording and the user keymap both key off.
    /// The built-in prefix waiting for its second key (`g`, `z`, `Ctrl-w`).
    pub fn prefix(&self) -> Option<char> {
        match self.awaiting {
            Some(Awaiting::Prefix(p)) => Some(p),
            _ => None,
        }
    }

    pub fn is_clean(&self) -> bool {
        self.count.is_none()
            && self.op_count.is_none()
            && self.operator.is_none()
            && self.register.is_none()
            && self.partial.is_empty()
            && self.awaiting.is_none()
    }

    /// Feed one key. This is the whole of Normal- and Visual-mode input.
    pub fn feed(&mut self, key: Key, keymap: &Keymap, table: Table) -> Resolution {
        self.last_key = Some(key);
        // 1. An owed argument beats everything: `f` takes the next key whatever
        //    it is bound to, or `fd` would delete instead of seeking a `d`.
        if let Some(awaiting) = self.awaiting.take() {
            return self.take_argument(awaiting, key, keymap, table);
        }

        // 2. The user keymap, checked before the built-ins so a binding can
        //    shadow one. It applies with an operator pending too — that is what
        //    lets a rebound MOTION complete a rebound operator, which is the
        //    whole reason the grammar moved behind the keymap.
        if let Some(res) = self.user_binding(key, keymap, table) {
            return res;
        }

        // 3. The operator's own key again is its doubled linewise form: `dd`,
        //    and equally `guu`, where the second `u` is bound to undo.
        if let (Some(op), Some(k)) = (self.operator, self.op_key) {
            if k == key {
                return self.emit(Action::Operator { op, target: Target::Line });
            }
        }

        // 4. A count prefix. A leading `0` is the LineStart motion, not a digit.
        if let Some(c @ '0'..='9') = key.as_char() {
            if c != '0' || self.count.is_some() {
                let d = c as usize - '0' as usize;
                // Saturating: twenty digits must not overflow. The repeat is
                // capped where the count is spent (`take_count`).
                self.count = Some(self.count.unwrap_or(0).saturating_mul(10).saturating_add(d));
                return Resolution::Pending;
            }
        }

        // 5. The built-in grammar.
        let verb = match table {
            Table::Normal | Table::Rendered => bindings::normal_for_line(key, table == Table::Rendered),
            Table::Visual => bindings::visual(key),
        };
        match verb {
            Some(v) => self.apply_verb(v, table),
            None => {
                self.reset();
                Resolution::Invalid
            }
        }
    }

    /// Resolve a key against the user's `[keys.*]` table, collecting a
    /// multi-key sequence if one is in flight. `None` means "not ours" — a
    /// lone unbound key falls through to the built-in grammar.
    fn user_binding(&mut self, key: Key, keymap: &Keymap, table: Table) -> Option<Resolution> {
        self.partial.push(key);
        match keymap.lookup(table.name(), &self.partial) {
            Lookup::Found(verb) => {
                let verb = verb.clone();
                self.partial.clear();
                Some(self.apply_verb(verb, table))
            }
            Lookup::Prefix => Some(Resolution::Pending),
            Lookup::None => {
                // A fresh single key with no binding falls through to the
                // built-ins; a longer failed sequence is simply dropped.
                let lone = self.partial.len() == 1;
                self.partial.clear();
                if lone {
                    None
                } else {
                    self.reset();
                    Some(Resolution::Invalid)
                }
            }
        }
    }

    /// Fold one resolved verb into the pending state.
    fn apply_verb(&mut self, verb: Verb, table: Table) -> Resolution {
        match verb {
            Verb::Motion(m) => self.with_target(Target::Motion(m), table),
            Verb::Goto(fallback) => {
                // `5G` is line 5; a bare `G` is the buffer end. The count is
                // the TARGET here, so it must not also repeat the motion —
                // and one typed before an operator counts too: `5dG` deletes
                // to line 5, and `2d3G` to line 6, the counts multiplying.
                let m = match (self.op_count.take(), self.count.take()) {
                    (None, None) => fallback,
                    (op, n) => {
                        let line = op.unwrap_or(1).saturating_mul(n.unwrap_or(1));
                        crate::text::motion::Motion::GotoLine(line.saturating_sub(1))
                    }
                };
                self.with_target(Target::Motion(m), table)
            }
            Verb::Operator(op) => {
                if table.is_visual() {
                    // The selection is already the range.
                    return self.emit(Action::Operator { op, target: Target::Selection });
                }
                if self.operator == Some(op) {
                    // `dd` — the doubled form is linewise on the current lines.
                    return self.emit(Action::Operator { op, target: Target::Line });
                }
                // A different pending operator (`dc`) is invalid: the command
                // is dropped, as vim cancels it.
                if self.operator.is_some() {
                    self.reset();
                    return Resolution::Invalid;
                }
                self.operator = Some(op);
                self.op_key = self.partial.last().copied().or(self.last_key);
                // Set the count typed so far aside for the motion's own count.
                self.op_count = self.count.take();
                Resolution::Pending
            }
            Verb::Object { around } => {
                if !table.is_visual() && self.operator.is_none() {
                    // Bare `i`/`a` in Normal mode are Insert and Append; the
                    // grammar only reads them as objects behind an operator.
                    return self.apply_verb(
                        Verb::Act(if around { Action::Append } else { Action::Insert }),
                        table,
                    );
                }
                self.awaiting = Some(Awaiting::Object { around });
                Resolution::Pending
            }
            Verb::Find { forward, till } => {
                self.awaiting = Some(Awaiting::FindChar { forward, till });
                Resolution::Pending
            }
            Verb::ReplaceChar => {
                self.awaiting = Some(Awaiting::ReplaceChar);
                Resolution::Pending
            }
            Verb::Register => {
                self.awaiting = Some(Awaiting::Register);
                Resolution::Pending
            }
            Verb::Prefix(p) => {
                self.awaiting = Some(Awaiting::Prefix(p));
                Resolution::Pending
            }
            // Esc always resolves: it is how you abandon a half-typed command.
            Verb::Act(action @ Action::NormalMode) => {
                self.reset();
                Resolution::Command(Command::bare(action))
            }
            Verb::Act(action) => {
                // Any other direct action does not combine with a pending
                // operator; a dangling one makes the key a no-op.
                if self.operator.is_some() {
                    self.reset();
                    return Resolution::Invalid;
                }
                self.emit(action)
            }
        }
    }

    /// A motion or object: it gives a pending operator its range, or moves.
    fn with_target(&mut self, target: Target, table: Table) -> Resolution {
        match self.operator.take() {
            Some(op) => self.emit(Action::Operator { op, target }),
            None => match (target, table.is_visual()) {
                // In Visual an object becomes the selection rather than a range
                // to operate on: `vi(` selects, ready for any verb.
                (Target::Object { key, around }, true) => {
                    self.emit(Action::SelectObject { key, around })
                }
                (Target::Motion(m), _) => self.emit(Action::Move(m)),
                (Target::Object { key, around }, false) => {
                    self.emit(Action::SelectObject { key, around })
                }
                _ => {
                    self.reset();
                    Resolution::Invalid
                }
            },
        }
    }

    /// The key an argument-taking verb was waiting for.
    fn take_argument(
        &mut self,
        awaiting: Awaiting,
        key: Key,
        keymap: &Keymap,
        table: Table,
    ) -> Resolution {
        match awaiting {
            // Enter after `f` is no character to find: the command is
            // dropped, as Neovim's beep.
            Awaiting::FindChar { forward, till } => match key.literal() {
                Some(target) => self.with_target(
                    Target::Motion(crate::text::motion::Motion::FindChar { target, forward, till }),
                    table,
                ),
                None => {
                    self.reset();
                    Resolution::Invalid
                }
            },
            Awaiting::ReplaceChar => match key.replacement() {
                Some(c) => self.emit(Action::ReplaceChar(c)),
                None => {
                    self.reset();
                    Resolution::Invalid
                }
            },
            Awaiting::Object { around } => match key.as_char() {
                Some(obj) => self.with_target(Target::Object { key: obj, around }, table),
                None => {
                    self.reset();
                    Resolution::Invalid
                }
            },
            // A register prefix qualifies the command still to come, so unlike
            // every other prefix it leaves the pending count and operator
            // alone: `"a2dd` is one command. A key that is no character
            // (`Esc` above all) abandons the whole command, as it does after
            // `f` or `r`, so `3"<Esc>j` moves one line.
            Awaiting::Register => match key.as_char() {
                Some(name) => {
                    if name.is_ascii_alphanumeric() || matches!(name, '"' | '+' | '*') {
                        self.register = Some(name);
                    }
                    Resolution::Pending
                }
                None => {
                    self.reset();
                    Resolution::Invalid
                }
            },
            Awaiting::Prefix(p) => match bindings::after_prefix(p, key) {
                Some(verb) => self.apply_verb(verb, table),
                // An unknown second key drops the sequence, as vim does — but
                // the user keymap may still bind it (`z` is a config prefix).
                None => match self.user_binding(key, keymap, table) {
                    Some(res) => res,
                    None => {
                        self.reset();
                        Resolution::Invalid
                    }
                },
            },
        }
    }

    /// Package the pending state into a command and clear it.
    fn emit(&mut self, action: Action) -> Resolution {
        let counted = self.count.is_some() || self.op_count.is_some();
        let count = self.take_count();
        let register = self.register;
        self.reset();
        Resolution::Command(Command { counted, ..Command::new(action, count, register) })
    }

    /// Consume the pending count(s), defaulting to 1. An operator count and a
    /// motion count MULTIPLY, as in vim.
    fn take_count(&mut self) -> usize {
        let motion = self.count.take().unwrap_or(1).max(1);
        let operator = self.op_count.take().unwrap_or(1).max(1);
        motion.saturating_mul(operator).min(MAX_COUNT)
    }

}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::schema::KeysConfig;
    use crate::text::motion::Motion;

    fn keymap() -> Keymap {
        Keymap::from_config(&KeysConfig::default(), " ").0
    }

    /// Feed a string of plain keys, returning every command that resolved.
    fn run(p: &mut Pending, keys: &str, table: Table) -> Vec<Command> {
        let km = keymap();
        let mut out = Vec::new();
        for c in keys.chars() {
            if let Resolution::Command(cmd) = p.feed(Key::char(c), &km, table) {
                out.push(cmd);
            }
        }
        out
    }

    fn one(keys: &str) -> Command {
        let mut p = Pending::default();
        let cmds = run(&mut p, keys, Table::Normal);
        assert_eq!(cmds.len(), 1, "{keys:?} should resolve exactly once: {cmds:?}");
        cmds.into_iter().next().unwrap()
    }

    #[test]
    fn function_key_events_are_preserved() {
        use ratatui::crossterm::event::{KeyCode as Ct, KeyEvent, KeyModifiers};

        for n in 1..=12 {
            let event = KeyEvent::new(Ct::F(n), KeyModifiers::NONE);
            let key = Key::from_event(event).expect("function key should be supported");
            assert_eq!(key.code, KeyCode::F(n));
        }
    }

    #[test]
    fn a_bare_motion_moves() {
        let cmd = one("w");
        assert_eq!(cmd.action, Action::Move(Motion::WordForward { big: false }));
        assert_eq!(cmd.count, 1);
    }

    #[test]
    fn counts_multiply_across_the_operator() {
        let cmd = one("2d3w");
        assert_eq!(
            cmd.action,
            Action::Operator {
                op: Operator::Delete,
                target: Target::Motion(Motion::WordForward { big: false }),
            }
        );
        assert_eq!(cmd.count, 6, "2 × 3");
    }

    #[test]
    fn a_doubled_operator_is_linewise() {
        let cmd = one("dd");
        assert_eq!(
            cmd.action,
            Action::Operator { op: Operator::Delete, target: Target::Line }
        );
        // `3dd` is three lines.
        assert_eq!(one("3dd").count, 3);
    }

    #[test]
    fn a_register_survives_the_count_and_operator() {
        let cmd = one("\"a2dd");
        assert_eq!(cmd.register, Some('a'));
        assert_eq!(cmd.count, 2);
        assert_eq!(
            cmd.action,
            Action::Operator { op: Operator::Delete, target: Target::Line }
        );
    }

    #[test]
    fn text_objects_need_an_operator_in_normal_mode() {
        assert_eq!(
            one("diw").action,
            Action::Operator {
                op: Operator::Delete,
                target: Target::Object { key: 'w', around: false },
            }
        );
        // Bare `i` is Insert, not an object.
        assert_eq!(one("i").action, Action::Insert);
        assert_eq!(one("a").action, Action::Append);
    }

    #[test]
    fn find_takes_the_next_key_whatever_it_is_bound_to() {
        assert_eq!(
            one("fd").action,
            Action::Move(Motion::FindChar { target: 'd', forward: true, till: false }),
            "`fd` seeks a `d`; it must not start a delete"
        );
        assert_eq!(
            one("dt,").action,
            Action::Operator {
                op: Operator::Delete,
                target: Target::Motion(Motion::FindChar {
                    target: ',',
                    forward: true,
                    till: true
                }),
            }
        );
    }

    #[test]
    fn g_is_a_prefix_for_motions_and_writer_verbs() {
        assert_eq!(one("gg").action, Action::Move(Motion::BufferStart));
        assert_eq!(one("5gg").action, Action::Move(Motion::GotoLine(4)));
        assert_eq!(one("gb").action, Action::ToggleBold);
        assert_eq!(one("g3").action, Action::SetHeading(3));
        assert_eq!(
            one("gUiw").action,
            Action::Operator {
                op: Operator::Uppercase,
                target: Target::Object { key: 'w', around: false },
            }
        );
    }

    /// `g~` is an operator like `gu`: doubled (`g~~`, `g~g~`) it takes
    /// lines, and it takes a motion with a count.
    #[test]
    fn g_tilde_is_the_toggle_case_operator() {
        let line = Action::Operator { op: Operator::ToggleCase, target: Target::Line };
        assert_eq!(one("g~~").action, line);
        assert_eq!(one("g~g~").action, line);
        assert_eq!(one("3g~~").count, 3);
        let cmd = one("2g~3w");
        assert_eq!(
            cmd.action,
            Action::Operator {
                op: Operator::ToggleCase,
                target: Target::Motion(Motion::WordForward { big: false }),
            }
        );
        assert_eq!(cmd.count, 6);
        let mut p = Pending::default();
        assert_eq!(
            run(&mut p, "g~", Table::Visual)[0].action,
            Action::Operator { op: Operator::ToggleCase, target: Target::Selection }
        );
    }

    /// After `f` `t` `F` `T` and `r`, the Tab key (or `Ctrl-i`) is a tab,
    /// and after `r` Enter (or `Ctrl-m`, `Ctrl-j`) a line break; Enter
    /// after `f` and `Shift-Tab` after either are no character, and drop
    /// the command, as Neovim's beep.
    #[test]
    fn find_and_replace_take_tab_and_enter_as_neovim() {
        let km = keymap();
        let key = |code, ctrl, shift| Key { code, ctrl, alt: false, shift };
        let feed = |first: char, k: Key| {
            let mut p = Pending::default();
            p.feed(Key::char(first), &km, Table::Normal);
            let res = p.feed(k, &km, Table::Normal);
            assert!(p.is_clean());
            match res {
                Resolution::Command(cmd) => Some(cmd.action),
                _ => None,
            }
        };
        let tab = key(KeyCode::Tab, false, false);
        let ctrl_i = key(KeyCode::Char('i'), true, false);
        let shift_tab = key(KeyCode::Tab, false, true);
        let enter = key(KeyCode::Enter, false, false);
        for (first, forward, till) in [('f', true, false), ('F', false, false), ('t', true, true), ('T', false, true)] {
            let found = Some(Action::Move(Motion::FindChar { target: '\t', forward, till }));
            assert_eq!(feed(first, tab), found, "{first}<Tab>");
            assert_eq!(feed(first, ctrl_i), found, "{first}<C-i>");
            assert_eq!(feed(first, shift_tab), None, "{first}<S-Tab>");
            assert_eq!(feed(first, enter), None, "{first}<CR>");
        }
        assert_eq!(feed('r', tab), Some(Action::ReplaceChar('\t')));
        assert_eq!(feed('r', ctrl_i), Some(Action::ReplaceChar('\t')));
        assert_eq!(feed('r', shift_tab), None);
        for k in [enter, key(KeyCode::Char('m'), true, false), key(KeyCode::Char('j'), true, false)] {
            assert_eq!(feed('r', k), Some(Action::ReplaceChar('\n')), "r then {k:?}");
        }
    }

    #[test]
    fn a_count_before_goto_is_the_line_number() {
        assert_eq!(one("42G").action, Action::Move(Motion::GotoLine(41)));
        assert_eq!(one("42G").count, 1, "the count was spent on the target");
        assert_eq!(one("G").action, Action::Move(Motion::BufferEnd));
        // A line number is not a repeat, so the cap does not apply to it.
        assert_eq!(one("150000G").action, Action::Move(Motion::GotoLine(149_999)));
    }

    /// Twenty-odd digits neither overflow nor repeat a command without bound.
    #[test]
    fn a_huge_count_saturates_and_its_repeat_is_capped() {
        assert_eq!(one("99999999999999999999999j").count, MAX_COUNT);
        assert_eq!(one("99999d99999j").count, MAX_COUNT, "the product too");
        assert_eq!(
            one("99999999999999999999999G").action,
            Action::Move(Motion::GotoLine(usize::MAX - 1))
        );
    }

    #[test]
    fn visual_operators_fire_on_the_selection() {
        let mut p = Pending::default();
        let cmds = run(&mut p, "d", Table::Visual);
        assert_eq!(
            cmds[0].action,
            Action::Operator { op: Operator::Delete, target: Target::Selection }
        );

        // `u`/`U` are the case operators in Visual, not undo.
        let mut p = Pending::default();
        assert_eq!(
            run(&mut p, "u", Table::Visual)[0].action,
            Action::Operator { op: Operator::Lowercase, target: Target::Selection }
        );

        // An object SELECTS rather than operating.
        let mut p = Pending::default();
        assert_eq!(
            run(&mut p, "i(", Table::Visual)[0].action,
            Action::SelectObject { key: '(', around: false }
        );
    }

    #[test]
    fn a_dangling_operator_swallows_a_direct_action() {
        let mut p = Pending::default();
        let cmds = run(&mut p, "dp", Table::Normal);
        assert!(cmds.is_empty(), "`dp` is not a command: {cmds:?}");
        assert!(p.is_clean(), "and it leaves nothing pending");
    }

    /// The point of the relocation: config can move an OPERATOR, and it keeps
    /// its whole grammar — counts, motions, objects, the doubled form — which
    /// the old action-only overlay could not express at all.
    #[test]
    fn config_can_rebind_the_grammar_itself() {
        let mut cfg = KeysConfig::default();
        cfg.normal.insert("s".into(), "operator_delete".into());
        cfg.normal.insert("m".into(), "word_forward".into());
        let (km, warnings) = Keymap::from_config(&cfg, " ");
        assert!(warnings.is_empty(), "{warnings:?}");

        let mut p = Pending::default();
        let fire = |p: &mut Pending, keys: &str| -> Option<Command> {
            let mut last = None;
            for c in keys.chars() {
                if let Resolution::Command(cmd) = p.feed(Key::char(c), &km, Table::Normal) {
                    last = Some(cmd);
                }
            }
            last
        };

        // The rebound operator takes a rebound motion, with counts.
        let cmd = fire(&mut p, "2s3m").expect("s + m resolves");
        assert_eq!(
            cmd.action,
            Action::Operator {
                op: Operator::Delete,
                target: Target::Motion(Motion::WordForward { big: false }),
            }
        );
        assert_eq!(cmd.count, 6);

        // …its doubled form works on the new key, not on `d`.
        let cmd = fire(&mut p, "ss").expect("ss is the linewise form");
        assert_eq!(
            cmd.action,
            Action::Operator { op: Operator::Delete, target: Target::Line }
        );

        // …and it takes text objects.
        let cmd = fire(&mut p, "siw").expect("s + object");
        assert_eq!(
            cmd.action,
            Action::Operator {
                op: Operator::Delete,
                target: Target::Object { key: 'w', around: false },
            }
        );
    }

    #[test]
    fn escape_clears_a_half_typed_command() {
        let mut p = Pending::default();
        let km = keymap();
        p.feed(Key::char('2'), &km, Table::Normal);
        p.feed(Key::char('d'), &km, Table::Normal);
        assert!(!p.is_clean());
        let esc = Key { code: KeyCode::Esc, ctrl: false, alt: false, shift: false };
        match p.feed(esc, &km, Table::Normal) {
            Resolution::Command(cmd) => assert_eq!(cmd.action, Action::NormalMode),
            _ => panic!("Esc resolves to NormalMode"),
        }
        assert!(p.is_clean());
    }

    /// `"` then `Esc` abandons the whole half-typed command, as `Esc` does
    /// after `f` or `t`: `3"<Esc>j` moves one line and `d"<Esc>j` deletes
    /// nothing.
    #[test]
    fn escape_after_a_register_prefix_clears_the_count_and_operator() {
        let km = keymap();
        let esc = Key { code: KeyCode::Esc, ctrl: false, alt: false, shift: false };
        for before in ["3\"", "d\"", "2d\""] {
            let mut p = Pending::default();
            run(&mut p, before, Table::Normal);
            p.feed(esc, &km, Table::Normal);
            assert!(p.is_clean(), "{before:?} then Esc leaves nothing pending");
            let cmds = run(&mut p, "j", Table::Normal);
            assert_eq!(cmds.len(), 1, "{before:?}<Esc>j: {cmds:?}");
            assert_eq!(cmds[0].action, Action::Move(Motion::Down), "{before:?}<Esc>j");
            assert_eq!(cmds[0].count, 1, "{before:?}<Esc>j");
            assert_eq!(cmds[0].register, None, "{before:?}<Esc>j");
        }
    }
}
