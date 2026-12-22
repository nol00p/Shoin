# Export

`:export` writes the finished document — embeds expanded — as Markdown, plain
text, a self-contained HTML page, or a PDF. The same export runs from the
shell without opening the editor.

## From the editor

```
  :export [md|txt|html|pdf] [justify]
```

Save the document with `:w` before exporting. The command opens a save dialog with a suggested name you can change: the document's
name with the format's extension, beside it. The default format is `md`, and
since `notes.md` is the document itself, its Markdown export is named
`notes-export.md`.

HTML and PDF export run in the background. You can keep editing while they
run. Before writing, Shoin rechecks the destination’s identity and metadata.
It also checks that the destination is distinct from the document and anything
the export reads from it.

## From the shell

```sh
shoin --export notes.md --format html --out notes.html
shoin --export notes.md --format txt --stdout | wc -l
shoin --export notes.md --format html --justify --out notes.html
```

Without `--out` or `--stdout`, the file is written beside the document
under the name `:export` suggests. Export works in pipelines and build scripts. Config
warnings go to stderr. See the [command-line reference](reference/cli.md).

To read a note in the terminal rather than write a file, use `shoin -p`
instead: it prints the page as the editor shows it, styled, with pictures.
`--export` is for files and pipelines. See [Reading](reading.md#print-a-note).

## Formats

| Format | What you get |
|---|---|
| `md` | Markdown with every embed expanded |
| `txt` | plain text |
| `html` | one self-contained page; pictures are carried inside it as `data:` URIs, math is MathML when `pandoc` is installed |
| `pdf` | through `pandoc` and a layout engine (`typst` is the smallest) |

## Details

- `:export` and `--export` refuse [TeX files](tex.md). Use `shoin -p paper.tex`
  to read one in the terminal.

- Plain text keeps list indentation inside quotes: a nested item is
  indented after the quote's `>` markers as it is outside a quote. A list
  item is never wrapped, with or without `justify`.
- `justify` stretches every wrapped line but a paragraph's last to fill the
  measure. It applies to `html` and `txt` only: `md` and `pdf` have no layout
  of their own to stretch, so they refuse it.
- PDF export needs `pandoc` and a layout engine. If one is missing, the error
  names which.
- HTML export uses `pandoc` when it is on your `PATH` to turn math into
  MathML, which browsers draw without a script. Without it
  the formulas stay TeX, between `\(` `\)` and `\[` `\]`, and the export
  adds `math left as TeX: no pandoc` to its message (on stderr from the
  shell). See [Math](math.md#printing-and-export).
- With a configured Mermaid renderer, HTML and PDF export replace supported
  Mermaid fences with static diagrams.
  Missing or failed diagrams keep their source and report a diagnostic.
  Markdown and plain text retain Mermaid source. See [Mermaid](mermaid.md#export-diagrams).
- `--stdout` works for the text formats only. To pipe a PDF, give
  `--out /dev/stdout`: `shoin --export notes.md --format pdf --out
  /dev/stdout | lpr`.
- `--out` also takes a character device such as `/dev/null` or a tty, a
  named pipe, or a descriptor such as `/dev/fd/4` or `>(lpr)`, written as
  it is. A named pipe nothing is reading fails at once instead of waiting.
  Export refuses a directory, a socket and a block device.
- Export is clean by default: math as math, tables as tables, code
  highlighted, whatever your `[markdown]` settings show in the editor. With
  `export_follows_settings = true` under `[markdown]`, `txt` and `html`
  follow those settings instead, so syntax switched off in the editor
  exports as plain text; `math = false` then also reaches `pdf`, where `$`
  stays a dollar sign.
- An unresolved embed exports as a visible placeholder, never a silent gap.
- File export writes through symlinks and overwrites existing files in place.
  It uses the destination file’s write permissions.
  A write error after truncation can leave an existing destination empty or partially written.
- Export refuses a destination that is the document itself or any note or
  picture it embeds, under any name: through `..`, a symlink or a hard link.
  `html` and `pdf` also refuse a picture the document links to
  (`![alt](img/p.png)`), since they read it to put it on the page.
- In `html`, a wiki link becomes a link to `<note>.html`. A wiki link whose
  target has a scheme (`[[https://…]]`) or starts with `//` exports as plain
  text: it names an address, not a note. In `txt` a wiki link is its label.
- In `html`, each heading gets an id from its text; a repeated heading
  gets `-1`, `-2` added, as on GitHub. A line ending in two spaces or a
  backslash breaks the line (`<br>`); in `txt` the line just ends there, and
  the spaces or backslash go. Consecutive `>` lines are one quoted
  paragraph; a bare `>` starts the next.
- A fenced code block inside a quote exports as code, nested quotes and
  `~~~` fences included. A tab after `>` counts as the marker's space, as in
  CommonMark.
- Setext headings (`Title` over `=====`), footnotes, indented code blocks
  and raw HTML are not part of Shoin's Markdown. They export as the text
  they are.
- A link or picture title (`[a](url "title")`) becomes the `title`
  attribute in `html`; `txt` drops it.
- A relative picture path is read from the document's folder. `md` written
  to another folder gets its picture paths rewritten to work from there;
  `pdf` hands pandoc absolute paths, so it works from any folder. `txt`
  names a picture as `[image: alt]`. Relative links to other files are not
  rewritten.
