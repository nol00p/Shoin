# TeX files

A file whose name ends in `.tex` opens as TeX source. Shoin highlights it and
edits it like any other text, with Vim's keys, but reads none of it as
Markdown: what you see is what is in the file.

## Highlighting

Each kind of TeX takes a colour your theme already has for code, so every
theme works:

| What | Example | Drawn in |
| --- | --- | --- |
| Commands and control symbols | `\emph`, `\@name`, `\\`, `\%`, `\,` | the keyword colour |
| Environment names | `itemize` in `\begin{itemize}` | the function colour |
| Braces, brackets, `&` and `~` | `{` `}` `[` `]` | the punctuation colour |
| Comments | `% to the end of the line` | the comment colour |
| Math | `$x^2$`, `\(x\)`, `$$…$$`, `\[…\]`, `align*` | the code colour |
| Verbatim | `verbatim`, `lstlisting`, `minted`, `comment`, `\verb!…!` | the code colour on the code background |
| Titles | the argument of `\section{…}`, `\chapter`, `\title` | bold |

Inside verbatim nothing else is read: a `%` there is not a comment and a `$`
opens no math. Display math and environments run over as many lines as they
take.

## What works

- Every Vim motion, operator, text object, search, `:s`, register, undo and
  Visual mode, as in any file. `w` stops at `\`, at the command name and at
  each brace, as in Neovim.
- `:w`, `:saveas`, splits, buffers, the file tree and the finder.
- `gx` opens the URL under the cursor, in `\url{…}` and `\href{…}` too.
- `shoin -p paper.tex` prints the file highlighted, with its math drawn, on
  a terminal, and as it is when piped. `shoin -R paper.tex` opens it
  read-only.
- With `editor.auto_pair` on, brackets and `"` pair as usual, but `` ` ``
  and `'` do not: TeX quotes are ``` ``like this'' ```.

## Following a file

Press `gf` anywhere on `\input{chapters/one}`, `\include{two.tex}` or
`\includegraphics[width=4cm]{plot}`, including the options and braces.
`Ctrl-6` or `Ctrl-^` takes you back.

Shoin looks beside the current file unless the path is absolute. It tries
the name as written first. For `\input` and `\include` it then adds `.tex`.
For `\includegraphics` it tries `.pdf`, `.png`, `.jpg`, `.jpeg` and `.eps` in
order. It opens the first file it finds as text. A binary image that isn't
valid UTF-8 gives an error. A missing file gives an error too. Nothing is
created.

## What is not available

The Markdown verbs would write Markdown into TeX source, so they refuse and
say `not available in .tex files`, leaving the text as it was:

- the writing verbs (`gb`, `gi`, `gh`, `gk`, `gl`, `gt`, `ga`, `g0` to `g6`),
- the list verbs (`Alt-j`, `Alt-k`, `:fixlist`); Tab inserts a tab,
- `:export` and `shoin --export`, which read Markdown. Use
  `pandoc paper.tex -o paper.pdf` instead.

Headings, lists, tables, quotes, fences, embeds and Mermaid previews are
Markdown structure, so a `.tex` file has none of them, and nothing to fold.

## Math

Math is drawn the way [Math](math.md) draws it in Markdown: as Unicode or
laid out over several rows, and as its TeX where you edit it, so you edit
what is in the file. `layout.reveal` decides when that is, as in Markdown
(see [Live preview](live-preview.md)).

- Inline math, `$…$` and `\(…\)`, turns into its one-line Unicode form:
  `$\alpha^2$` shows as `α²`.
- Display math is laid out over several rows, centred in the column:
  `$$…$$`, `\[…\]`, and the `equation`, `equation*`, `align`, `align*`,
  `gather`, `gather*` and `displaymath` environments. The block opens on a
  line that starts with its opener, after any blanks.
- With the cursor on any line of a display block, the whole block shows its
  TeX, from `\begin{equation}` to `\end{equation}`. `j`, `k`, a click and a
  search reach into a block as they do in Markdown.
- `\label{…}`, `\tag{…}`, `\nonumber` and `\notag` are not drawn: equation
  numbers are what TeX prints, not part of the maths. `%` comments are not
  drawn either.

```text
\begin{align}
  a &= b + c \label{eq:a} \\
  d &= \alpha \beta \nonumber
\end{align}

a = b + c
d = αβ
```

Concealment is the switch: `:set conceal off`, `<leader>c` or
`layout.conceal = false` shows every line as written. `[markdown] math` is
about Markdown and does not apply to `.tex` files.

`shoin -p paper.tex` prints the math drawn on a terminal, and the file as it
is when piped. `shoin -R paper.tex` shows it drawn everywhere.

## Details

- `gf` reads a command and its braced path on one line. It ignores comments
  and verbatim text.
- The extension decides, in any case (`paper.tex`, `Paper.TEX`), when the
  file is opened, saved under a new name or renamed in the tree. `.sty`,
  `.cls` and `.bib` files stay plain text. Listing `.tex` in
  `[markdown] plain_text_extensions` does not change it.
- Inline math, `$…$` or `\(…\)`, ends with its line: a stray `$` colours the
  rest of one line, not the file. `\$` is a dollar sign.
- A display block (`$$`, `\[`) or an environment left open colours the rest
  of the file, as an unclosed fence does in Markdown. Only its own closer
  ends it: `$$` does not close `\[`, and `\end{verbatim*}` does not close
  `verbatim`.
- A `%` inside math is a comment, as TeX reads it, and the math goes on
  after it.
- After `\begin{verbatim}` the rest of its line is verbatim too, as in
  Neovim. After `\begin{lstlisting}` and `\begin{minted}` the rest of the line
  holds their options and language, and the body starts on the next line.
  The options are coloured as TeX, but a `$$` or `\[` in them opens nothing.
- A `comment` block ends only at a line that holds `\end{comment}` alone, as
  the comment package requires. The other verbatim environments end at their
  `\end` anywhere on a line.
- Display environments allow blanks before the braces in their delimiters,
  as in `\begin {equation}` and `\end {equation}`.
- `\verb` takes any delimiter but a blank or a letter, `\verb§…§` too.
- A title is bold up to its closing brace on the same line.
- The tree shows `.tex` files with the same icon as `.txt`.
- Math that is not laid out shows as its TeX: a display block wider than
  the column, one with no closer, one whose closer has text after it on its
  line (`\] and so`), and the environments the layout has no form for
  (`multline`, `flalign`, `alignat`, `eqnarray`). Commands the layout does
  not know, and your own `\newcommand` macros, are kept as written.
- A line that starts with display math and has text after its closer
  (`\[x\] and $y$`) shows as TeX, inline math on it included. So does the
  rest of a line that closes a display block.
- A display opener after text on its line (`see \[x\] here`) is drawn
  inline, as `$$x$$` is in a Markdown paragraph. One left open there
  (`see \[`) leaves the lines below it as TeX. An environment after text
  (`see \begin{equation}`) is not drawn.
- An unclosed display block shows as TeX to the end of the file, where its
  colour runs too; nothing below it is hidden.
- Nothing inside verbatim, or after a `%`, is math.
