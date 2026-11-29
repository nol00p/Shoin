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
- `shoin -p paper.tex` prints the file highlighted on a terminal, and as it
  is when piped. `shoin -R paper.tex` opens it read-only.
- With `editor.auto_pair` on, brackets and `"` pair as usual, but `` ` ``
  and `'` do not: TeX quotes are ``` ``like this'' ```.

## What is not available

The Markdown verbs would write Markdown into TeX source, so they refuse and
say `not available in .tex files`, leaving the text as it was:

- the writing verbs (`gb`, `gi`, `gh`, `gk`, `gl`, `gt`, `ga`, `g0` to `g6`),
- the list verbs (`Alt-j`, `Alt-k`, `:fixlist`); Tab inserts a tab,
- `gf`, which follows and creates Markdown notes,
- `:export` and `shoin --export`, which read Markdown. Use
  `pandoc paper.tex -o paper.pdf` instead.

Headings, lists, tables, quotes, fences, embeds and Mermaid previews are
Markdown structure, so a `.tex` file has none of them, and nothing to fold.

## Math

Math is highlighted as source and not drawn yet: `$\alpha$` shows as
`$\alpha$` everywhere, on the cursor's line or off it. Drawing it the way
[Math](math.md) draws it in Markdown is planned.

## Details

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
- `\end {equation}`, with blanks before the brace, closes like
  `\end{equation}`. `\verb` takes any delimiter but a blank or a letter,
  `\verb§…§` too.
- A title is bold up to its closing brace on the same line.
- The tree shows `.tex` files with the same icon as `.txt`.
