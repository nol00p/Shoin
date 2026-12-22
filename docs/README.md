# Shoin documentation

Start with [Getting started](getting-started.md). Each page opens with what the
feature does; the edge cases are under **Details** at the end.

**Using Shoin**

- [Getting started](getting-started.md) — install, requirements, first run
- [Live preview](live-preview.md) — move over finished text, see the source in Insert and Visual
- [Math](math.md) — inline `$…$` as Unicode, `$$` blocks laid out over several rows
- [Mermaid](mermaid.md) — terminal previews and static HTML/PDF export with Merman
- [Editing](editing.md) — motions, operators, text objects, lists, registers, Insert mode,
  [search and replace](editing.md#search-and-replace), [folding](editing.md#folding),
  [the `:` command line](editing.md#the-command-line)
- [Clipboard](clipboard.md) — the system clipboard, over SSH too, and pasting
- [Writing](writing.md) — writer verbs, focus, typewriter, zen, line numbers
- [Panels](panels.md) — file tree, fuzzy finder, buffers, splits
- [Notes](notes.md) — `[[links]]`, `![[embeds]]`, `gf`, `gx`, pictures
- [Reading](reading.md) — print a note with `-p`, page it, read one piped in, or open it read-only with `-R`
- [Export](export.md) — Markdown, text, HTML and PDF
- [Files](files.md) — saving, autosave, outside edits and the `:diff` merge
- [TeX files](tex.md) — `.tex` highlighting, math, `gf` and limits on Markdown commands
- [Configuration](configuration.md) — the config folder, themes, key bindings

**Reference**

- [Keys](reference/keys.md) — every key, by mode
- [Commands](reference/commands.md) — every `:` command
- [Configuration defaults](reference/config.md) — the shipped settings
- [Command line](reference/cli.md) — `shoin`'s flags

**Background**

- [Design notes](design.md) — why Shoin works the way it does
- [Changelog](../CHANGELOG.md)

Inside the editor, `:help` (or `<leader>hl`) covers the same ground in tabs
by task, with search, and `:help <word>` opens at any key, command or
setting.
