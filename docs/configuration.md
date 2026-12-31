# Configuration

Config is a folder of TOML files, `~/.config/shoin/*.conf`, merged together so
you can split settings by category. Every key is optional, and saving a file
updates the running editor. You don't need a config at all: every default,
the leader keys included, is built in.

```sh
shoin --init-config      # write an editable copy of the defaults to ~/.config/shoin/
shoin --print-config     # print the whole resolved config
```

The annotated defaults also live in this repo's [`shoin/`](../shoin/) folder,
one file per category: `editor`, `glyphs`, `input`, `keys`, `layout`, `theme`
and `tree`. See [Configuration defaults](reference/config.md) for the full listing.

## Common settings

```toml
[layout]
reveal     = "insert"     # "cursor" shows source on the cursor’s line in Normal too
measure    = 72           # text width in columns  (:set measure=N to change live)
typewriter = false        # keep the cursor line centered
focus      = "off"        # "paragraph" or "sentence" dims everything else
numbers    = "off"        # "relative" or "absolute" line-number gutter

[theme]
# The default is Tokyo Night (dark). Override individual colors, or point
# `name` at ~/.config/shoin/themes/<name>.toml.
background = "#1a1b26"     # "none" for the terminal's own (a transparent one too)
text       = "#c0caf5"

[input]
leader = " "

[editor]
scroll_off        = 3     # rows to keep above and below the cursor when possible
autosave          = false # write modified named buffers on a timer
autosave_interval = 3     # minutes between them, 1–5
autoreload        = true  # take a file's changes back when it is edited
                          # elsewhere — only if you have nothing unsaved
list_renumber     = true  # keep 1. 2. 3. in sequence when an item moves
list_tab          = true  # Tab / Shift-Tab in Insert indent a list item
tab_width         = 4     # a tab stop every N cells, the columns a tab
                          # counts in an indent, and the indent step
                          # (:set tab_width=N to change live)
table_align       = "auto" # line up a table's columns on leaving Insert;
                           # "manual" leaves it to ga

[hints]
enabled = true            # the key hints in the bottom row; false hides them

[tree]
show_hidden = false       # dotfiles in the file tree (H toggles it live)
close_on_open = false     # close the tree once it opens a file
root = "file"             # where <leader>fe / ff open: "file" (the edited
                          # file's folder) or "cwd" (where Shoin was launched)

[keys.normal]
"<leader>w" = "save"
```

| Section | What it holds |
|---|---|
| `[layout]` | measure, alignment, focus, numbers, typewriter, conceal, reveal, line spacing |
| `[theme]` | every color, from the background to syntax highlighting and diff |
| `[input]` | leader, mouse, the Insert-mode escape alias |
| `[editor]` | indenting, pairs, list numbering and `Tab`, saving, autosave, autoreload, clipboard |
| `[tree]` | file-tree options |
| `[transclude]` | how embeds resolve and display |
| `[markdown]` | syntax styling, export settings, and [Mermaid previews and export](mermaid.md) |
| `[glyphs]` | bullets, task boxes, bars and icons; `nerd_fonts = false` for plain fallbacks |
| `[status]` | whether the status line appears, for how long, and what it shows |
| `[hints]` | the hint bar: the keys that matter right now, in the status line's row |
| `[cursor]` | cursor shape per mode, and blink |
| `[splash]` | the start screen picture: built-in, `"none"`, or a path to your own |
| `[keys.normal]` `[keys.insert]` `[keys.visual]` | key bindings |

`:set reveal` switches between `insert` and `cursor`. Both show the source
of a Visual selection and a search hit in hidden text. See
[Live preview](live-preview.md) and [Scrolling](editing.md#scrolling).

## Key bindings

A binding may name a whole **verb**, not just an action, so the Vim grammar
moves with it: `"s" = "operator_delete"` keeps counts, text objects and the
doubled form (`ss`) all working. Every name you can bind, with its default
key, is listed under [Action names](reference/keys.md#action-names).

The leader keys are bindings in `keys.conf` like any other — remap them, or
add your own. The shipped `keys.conf` is built in, and your `[keys.*]` merge
over it: a binding you write replaces the shipped one for that key, and
everything you don't mention stays. `"none"` removes a shipped binding:

```toml
[keys.normal]
"<leader>z" = "none"
"<C-j>"     = "list_item_down"   # Alt-j's action, for a terminal without Alt
"<C-k>"     = "list_item_up"
```

If you deleted a shipped binding from an older `keys.conf`, it is back now;
set it to `"none"` instead.

### Function keys

`F1` to `F12` are free for your own shortcuts: Shoin binds none of them.
Name one as `"<F5>"`, with modifiers if you like: `"<C-F5>"` is `Ctrl-F5`,
`"<S-F5>"` is `Shift-F5` and `"<M-F5>"` is `Alt-F5`.

```toml
[keys.normal]
"<F1>"   = "help"
"<F2>"   = "file_tree"
"<F5>"   = "save"
"<C-F5>" = "toggle_zen"

[keys.insert]
"<F5>"   = "save"                # each mode has its own bindings
```

Any [action name](reference/keys.md#action-names) works. If a key does
nothing, your terminal or desktop may be keeping it for itself, often `F10`
or `F11`.

## Where config is found

The first of these that exists wins:

1. `--config <path>`
2. `$SHOIN_CONFIG`
3. `./shoin.conf` (a single file)
4. `./shoin/` (a folder of `*.conf`)
5. `$XDG_CONFIG_HOME/shoin/`
6. `~/.config/shoin/`

Working-directory config (steps 3 and 4) cannot enable `mermaid_renderer`.

## Details

- The theme's `error` color applies to document errors, including Mermaid
  diagnostics and failed embeds. Status bar errors can use a separate
  foreground for contrast.
- On 16- and 256-color terminals, Shoin draws selections, search matches
  and substitution confirmations in their own text colors. Text on a
  `==highlight==` is drawn in black or white if its text color maps to the
  highlight background’s palette slot. Otherwise it keeps its text color.
  Explicit palette colors are kept, and truecolor terminals continue to use
  the theme’s RGB colors.
- A parse error keeps the running config instead of dropping you into a broken
  one. A malformed binding is skipped with a warning, never fatal.
- Bindings match exactly, so one that is also the start of a longer binding
  shadows it. Shoin warns about that at load time. To bind a prefix key such
  as `<leader>f` on its own, set the bindings under it to `"none"`.
- `[keys.insert]` takes single keys only. `"<S-Tab>"` names `Shift-Tab`.
- `list_renumber = false` leaves the numbers of a `1.` `2.` `3.` list as you
  wrote them when `>al`, `<al`, `Alt-j` or `Alt-k` moves an item. `list_tab =
  false` makes `Tab` follow `expand_tab` on a list item too — see
  [Editing](editing.md#lists).
- `table_align = "manual"` stops Shoin rewriting a table when you leave
  Insert; `ga` still aligns it on demand. See [Writing](writing.md#writer-verbs).
- `:e!` or `:reload` re-reads the config by hand.
- A leader that is a modifier or named key needs the same `<...>` wrapping a
  binding uses: `"<C-x>"`, not `"C-x"`.
