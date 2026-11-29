# Getting started

<p align="center">
  <img src="media/hero.gif" alt="Shoin's splash screen, the file tree, and a note opened from it" width="800">
</p>

Install Shoin and open a file. No config is needed. `i` to type, `Esc` to
stop, `:w` to save, `:q` to quit.

## Install

Shoin runs on macOS and Linux, on x86_64 or ARM.

**macOS**, with [Homebrew](https://brew.sh):

```sh
brew install nol00p/tap/shoin
```

**macOS or Linux**, with Cargo (Rust 1.88 or newer), from crates.io:

```sh
cargo install shoin
```

Or from a clone:

```sh
git clone https://github.com/nol00p/shoin
cd shoin
cargo install --path .
```

**macOS or Linux**, with the installer, which downloads a prebuilt binary
from the [latest release](https://github.com/nol00p/shoin/releases/latest):

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/nol00p/shoin/releases/latest/download/shoin-installer.sh | sh
```

The release page also has the plain `.tar.xz` archives, with a SHA-256
checksum for each, if you'd rather unpack the binary yourself.

Homebrew puts `shoin` on your `PATH` for you. Cargo and the installer put it
in `~/.cargo/bin`, which needs to be on your `PATH`. To try it without
installing, `cargo run -- notes.md` works from a clone.

Shoin needs no config. The leader bindings — `<leader>fe` for the file tree,
`<leader>ff` for the finder, and the rest — are built in. `<leader>` is
`Space` unless you remap it with `[input] leader`. To change settings,
write an annotated copy of the defaults:

```sh
shoin --init-config          # → ~/.config/shoin/*.conf
```

It never overwrites a config you already have unless you add `--force`.
([Why it isn't automatic](design.md#the-config-is-one-command-not-automatic).)

## Requirements

| | |
|---|---|
| **OS** | macOS or Linux, x86_64 or ARM — Windows is not supported yet |
| **Rust** | 1.88 or newer, only to build from source |
| **Terminal** | truecolor (24-bit), 256-color or 16-color support |
| **Font** | a [Nerd Font](https://www.nerdfonts.com/) — or set `glyphs.nerd_fonts = false` |
| **PDF export only** | `pandoc` and a layout engine: `brew install pandoc typst` on macOS; on Linux, pandoc from your package manager and typst from [its releases](https://github.com/typst/typst/releases) |
| **Mermaid only** | [Merman CLI](mermaid.md) (0.11.0 tested), for Mermaid previews and diagram export |

Markdown, text and HTML export need nothing beyond the binary.

## First run

```sh
shoin notes.md      # open a file (created on the first :w if it doesn't exist)
shoin               # a blank page, with a few ways in drawn on it
```

Started with no file, Shoin shows a bonsai and the ways in: the file tree, how
to start writing, how to name the file, `:help`, and how to leave. The picture
is drawn, not typed. The buffer underneath is empty, so the first key you press
is the first character of the file, and the picture is gone that same frame.

Then, in order: `i` to type, `Esc` (or `jk`) to stop, `:w` to save, `:q` to
quit. `:help` (or `<leader>hl`) explains everything else, in tabs by task
with search, and `:help <word>` opens at any key or setting.

Just reading? `shoin -p notes.md` prints a note as the editor shows it, and
`shoin -R notes.md` opens it read-only. Inside the editor, `:view` or `<leader>v`
switches to that read-only view and back. See [Reading](reading.md).

While you learn, the bottom row shows the keys that matter right now: in
each mode, in the file tree, and after a key like `<leader>` or `g` that waits
for another. A key that waits for another takes the row from the status line,
in Visual too, until the next key. The most used keys come first, so on a
narrow terminal the rarely used ones are cut off. On the `:` line, `Tab`
completes commands, paths and options, and the row lists the matches.
`:set hints off` hides the row for the session, and `enabled = false` under
`[hints]` for good.

`<leader>n` turns on line numbers. For Vim's relative numbers, which make counts
like `5j` easy to read off, set `numbers = "relative"` under `[layout]` or try
`:number relative`. To let a transparent terminal show through, set
`background = "none"` under `[theme]`.

## Where next

- [Live preview](live-preview.md), the one idea the editor is built on
- [Editing](editing.md) and [Writing](writing.md) for the keys
- [Notes](notes.md) to link and compose files
- [Reading](reading.md) to print, page or read a note without editing it
