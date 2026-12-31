<h1 align="center">Shoin</h1>

<p align="center">
  <em>A no-clutter terminal Markdown editor.</em><br>
  Modal editing, Obsidian-style live formatting, an iA&nbsp;Writer surface —
  one centered column of text and nothing else.
</p>

<p align="center">
  <a href="https://github.com/nol00p/shoin/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/nol00p/shoin/actions/workflows/ci.yml/badge.svg"></a>
  <img alt="License: Apache-2.0" src="https://img.shields.io/badge/license-Apache--2.0-blue.svg">
  <img alt="Rust 1.88+" src="https://img.shields.io/badge/rust-1.88%2B-orange.svg">
  <a href="https://cli.masoko.net/tools/shoin/"><img alt="Shoin on The Terminal Index" src="https://cli.masoko.net/badge/shoin.svg"></a>
  <a href="https://x.com/NoL00p"><img alt="X: @NoL00p" src="https://img.shields.io/badge/X-%40NoL00p-black?logo=x"></a>
</p>

<p align="center">
  <img src="docs/media/hero.gif" alt="Shoin starting on its bonsai splash screen, the hint bar listing what can follow the leader key, opening a project from the file tree, and moving through a note" width="900">
</p>

*Shoin* (書院) is the study alcove of a traditional Japanese house: a writing
desk built into a bay by the window, and nothing else in the room.

---

## Why Shoin

- **No permanent interface.** Text in a centered column and nothing else. The
  file tree, finder and splits open on a key and close on the same key.
  → [Panels](docs/panels.md)
- **Learn it as you go.** A bar along the bottom shows the keys for where
  you are, and after a key like `<leader>` or `g`, what can follow. `:help`
  is organised by task and searchable, and `:help <word>` opens at any key,
  command or setting. Turn the bar off once you know the keys.
  → [Keys](docs/reference/keys.md)
- **Live preview that never lies.** Every line shows the finished text:
  headings, bold and italic, quotes, task lists, tables and highlighted
  code. The cursor's line stays drawn in Normal mode and shows its Markdown
  in Insert and Visual modes, where you change it. Tables line up their
  columns in the file as you type.
  → [Live preview](docs/live-preview.md)
- **Diagrams from plain text.** A `mermaid` fence draws as a diagram, in
  text, or as a picture on kitty, Ghostty, WezTerm or iTerm2 with
  `mermaid_graphics`, and HTML and PDF export draw it as an image. The
  cursor in the fence shows its source. Off until you install the
  [Merman CLI](https://github.com/Latias94/merman) and set
  `mermaid_renderer`. → [Mermaid](docs/mermaid.md)
- **Vim grammar, plus writer verbs.** Operators, motions, text objects, counts,
  registers and `.` — and `gb` for bold, `gt` to tick a task, `g1`–`g6` for
  headings, `>al` and `Alt-j` to nest and move a list item with everything
  under it. `zc` folds a section or a list item into one line. Search with
  Vim patterns and replace across a line range with `:s`. Scrolling and the
  page keys place the view as Neovim does, and `:` commands and searches
  keep their history between sessions.
  → [Editing](docs/editing.md) · [Writing](docs/writing.md)
- **Notes that compose.** `[[links]]` you walk with `gf`, `![[embeds]]` that
  pull one note into another, and export to Markdown, text, HTML or PDF.
  → [Notes](docs/notes.md) · [Export](docs/export.md)
- **TeX files too.** A `.tex` file opens as TeX source, highlighted in
  every theme, with its math drawn as in Markdown, and `gf` follows
  `\input`, `\include` and `\includegraphics`. → [TeX files](docs/tex.md)
- **Reads like a pager, too.** `shoin -p notes.md` prints a note as the
  editor shows it — concealed, embeds expanded, pictures drawn — and
  `--pager` pages it. Pipe text in (`curl -s …/README.md | shoin -p`), or
  open a note with `shoin -R` to read it without changing it.
  → [Reading](docs/reading.md)
- **Careful with your files.** Atomic saves, no autosave unless you ask, and
  a merge view when something else edits a file you're working on.
  → [Files](docs/files.md)
- **Plain config, hot-reloaded.** A folder of TOML files; save one and the
  running editor updates. Bind any action to your own keys, `F1` to `F12`
  included. → [Configuration](docs/configuration.md)

`.md`, `.txt` and `.tex` only. It is not a code editor, though fenced code
blocks are highlighted in seventeen languages.

## See it work

**Formatting** — the finished page, drawn under the cursor too; its Markdown
in Insert and Visual modes, `gb`, `gi` and `g2` in place, and a table that
lines itself up on `Esc`.

<p align="center">
  <img src="docs/media/formatting.gif" alt="A note with headings, bold, italic, a quote, tasks, a table and code; the cursor moves over the drawn lines, Insert mode and a Visual selection show their Markdown, and a new table row lines the columns up on Esc" width="800">
</p>

**Math** — inline `$…$` drawn in Unicode and `$$` blocks laid out over
several rows; the cursor moves over a block row by row, `i` shows its TeX, and
an edit shows in the layout on `Esc`.

<p align="center">
  <img src="docs/media/math.gif" alt="A note with a sum and its limits, a matrix beside cases and the quadratic formula laid out over several rows; the cursor moves over the drawn sum, Insert mode shows its TeX, a row added to the matrix appears in its layout on Esc, and inline math shows eˣ and xᵦ until Insert mode shows their TeX" width="800">
</p>

**Mermaid** — a flowchart and a sequence diagram, drawn under the cursor too;
`i` shows a fence's source, and an edit shows in the diagram on `Esc`.

<p align="center">
  <img src="docs/media/mermaid.gif" alt="A note with a flowchart and a sequence diagram drawn as text; the cursor moves over the flowchart, Insert mode shows its Mermaid source, and a message added to the sequence diagram appears in it on Esc" width="800">
</p>

**Mermaid as pictures** — a state diagram and an ER diagram drawn as PNGs
with `mermaid_graphics = true`; `i` shows a fence's source, and a new field
shows in the picture on `Esc`. Needs kitty, Ghostty, WezTerm or iTerm2.

<p align="center">
  <img src="docs/media/mermaid-pictures.gif" alt="A note with a state diagram and an ER diagram drawn as pictures; the cursor moves over the state diagram, Insert mode shows its Mermaid source, and a field added to the ER diagram appears in the picture on Esc" width="800">
</p>

**Editing prose with Vim's grammar** — `ciw` and `.`, moving a paragraph with
`dap` and `p`, `ci(`, list items that continue themselves, undo and redo.

<p align="center">
  <img src="docs/media/editing.gif" alt="Editing a draft with ciw, dot-repeat, dap, ci( and list continuation" width="800">
</p>

**Composing a text from notes** — two notes embedded in an essay, `:embed full`
to read it without seams, `gf` to follow a link, and a new note created from a
link that didn't resolve yet.

<p align="center">
  <img src="docs/media/transclusion.gif" alt="An essay built from embedded notes, followed and edited with gf" width="800">
</p>

**Pictures in the text** — `![[picture.png]]` drawn as real pixels in the
column, under the cursor too, giving way to its link in Insert mode, and
moving with the text around it. Needs kitty, Ghostty, WezTerm or iTerm2.

<p align="center">
  <img src="docs/media/images.gif" alt="A note with a picture drawn in it; the picture stays drawn under the cursor, gives way to its link in Insert mode and moves with the text" width="800">
</p>

**Reading without editing** — `shoin -p` printing a note into the shell,
piped chapters paged through `less`, and `shoin -R` scrolling a note that can't
be changed.

<p align="center">
  <img src="docs/media/reading.gif" alt="A note printed into the shell with shoin -p, chapters piped through shoin -p --pager into less, and a note opened read-only with shoin -R, where dd is refused" width="800">
</p>

**A tour** — writer verbs, Insert mode, focus mode and the file tree.

<p align="center">
  <img src="docs/media/tour.gif" alt="Highlighting, ticking tasks, focus mode and the file tree in one note" width="800">
</p>

---

## Install

Shoin runs on **macOS and Linux**, on x86_64 and ARM. Windows isn't
supported yet: it isn't built or tested there.

**macOS**, with [Homebrew](https://brew.sh):

```sh
brew install nol00p/tap/shoin
```

**macOS or Linux**, with Cargo (Rust 1.88 or newer):

```sh
cargo install shoin
```

**macOS or Linux**, with the installer, which fetches a prebuilt binary:

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/nol00p/shoin/releases/latest/download/shoin-installer.sh | sh
```

It works with no config: the leader keys, such as `<leader>fe` for the file
tree, are built in. `<leader>` is `Space` unless you remap it.
`shoin --init-config` writes an annotated copy of the config to
`~/.config/shoin/` when you want to change it. You need a
truecolor terminal and a [Nerd Font](https://www.nerdfonts.com/) (or
`glyphs.nerd_fonts = false`). [Getting started](docs/getting-started.md)
covers the other ways to install and the optional PDF tools.

## First five minutes

```sh
shoin notes.md            # open a file; it's created on the first :w
shoin                     # a blank page with a few ways in drawn on it
shoin -p notes.md         # print it as the editor shows it (--pager to page it)
shoin -R notes.md         # read it: j/k scroll, q quits, i edits
cat README.md | shoin -p  # anything piped in
```

| Do this | Press |
|---|---|
| Type, then stop typing | `i` … `Esc` (or `jk`) |
| Save, quit | `:w`, `:q` |
| Bold the word under the cursor | `gb` |
| Open the file tree | `<leader>fe` |
| Follow a `[[link]]`, then come back | `gf`, then `Ctrl-^` |
| Dim everything but this paragraph | `:focus paragraph` |
| Open help, by task, with search | `<leader>hl` or `:help` |
| Look up one key or setting | `:help gb`, `:help measure` |

While you learn, the bar along the bottom shows the keys for where you are.
`:help` has the rest in tabs: Basics, Navigation, Editing, Writing, View,
Files, and Config, which explains every option.

## Documentation

- [Getting started](docs/getting-started.md) — install, requirements, first run
- [Live preview](docs/live-preview.md) — how concealment works
- [Math](docs/math.md) — inline `$…$` as Unicode, `$$` blocks laid out over several rows
- [Mermaid](docs/mermaid.md) — terminal previews and static HTML/PDF export with Merman
- [Editing](docs/editing.md) — motions, operators, text objects, lists, registers,
  [folding](docs/editing.md#folding), [the `:` command line](docs/editing.md#the-command-line)
- [Clipboard](docs/clipboard.md) — system clipboard, SSH, pasting
- [Writing](docs/writing.md) — writer verbs, focus, typewriter and zen modes
- [Panels](docs/panels.md) — file tree, finder, buffers, splits
- [Notes](docs/notes.md) — links, embeds, `gf`, pictures
- [Reading](docs/reading.md) — print or page a note, read one piped in, open it read-only
- [Export](docs/export.md) — Markdown, text, HTML, PDF, from the editor or the shell
- [TeX files](docs/tex.md) — `.tex` highlighting, drawn math, `gf` on `\input`
- [Files](docs/files.md) — saving, autosave, outside edits and `:diff`
- [Configuration](docs/configuration.md) — the config folder, themes, key bindings
- [Design notes](docs/design.md) — why Shoin works the way it does
- Reference: [keys](docs/reference/keys.md) · [commands](docs/reference/commands.md) · [command line](docs/reference/cli.md)
- [Changelog](CHANGELOG.md)

News and updates: [@NoL00p on X](https://x.com/NoL00p).

## License

Licensed under the **Apache License, Version 2.0**. See [LICENSE](LICENSE), or
<https://www.apache.org/licenses/LICENSE-2.0>.

Unless you state otherwise, any contribution you intentionally submit for
inclusion in this work is licensed as above, per section 5 of the License, with
no additional terms.

Every dependency is permissively licensed — MIT, Apache-2.0, ISC, Zlib,
Unlicense or CC0 — so nothing in the tree conflicts with distributing Shoin
under Apache-2.0.
