# Live preview

<p align="center">
  <img src="media/formatting.gif" alt="The cursor moving over rendered lines in Normal mode, the Markdown showing in Insert mode and in a Visual selection, and a table lining itself up on Esc" width="800">
</p>

Every line shows the finished text, with the markers hidden and the styling
applied. The Markdown source shows where you edit: on the cursor's line in
Insert mode, and on the lines a Visual selection touches. You always read
what the file will become, and always type into exactly what is in it.

```
  ▍A finished paragraph with bold text and a link.
  ▍
  ▍This is the line I am **editing** right now.           ← Insert mode
  ▍
  ▍ Another finished line with inline code.
```

In Normal mode the cursor moves over the text as you see it. `h` and `l`
step over hidden markers, `w`, `b` and `e` skip a word that is all markers
or a link's address, and `0` and `$` land on the first and last character
drawn, past a heading's `#`s, a bullet or a quote bar. `f`, `t` and their
repeats find the characters drawn. Inline math is one place to stand on. `i`, `a`, `o` and the other Insert keys show the line's
source. `gf` and `gx` follow a link from its text.

Laid-out math, Mermaid diagrams and expanded embeds stay drawn
under the cursor in Normal mode. `j` and `k` step through their rows, and
`i`, `a` or `o` show the source at the line that drew the row. To an edit in
Normal mode a drawn block is one piece: `dd`, `yy`, `cc` and `>>` take all of
its lines, delimiters included, and `p` puts it back whole. `x`, `r`, `~`,
`J` and `dw` are refused with `drawn block — press i to edit`.

To keep the cursor's line raw in every mode, as earlier versions did, set
`layout.reveal = "cursor"`, or type `:set reveal cursor`. `:set reveal`
alone switches between the two.

## What gets rendered

Headings, **bold**, *italic*, ~~strikethrough~~, `==highlight==`, `` `code` ``,
links and `[[wiki links]]`, `#tags`, lists with bullets and task boxes, block
quotes, tables, and fenced code. A fence that names its language is
syntax-highlighted, in seventeen languages; `:set code_syntax off` turns that
off. Inline math `$…$` turns into Unicode symbols, and a display block
between `$$` lines is laid out over several rows; in Insert mode the cursor
on any line of the block shows all of its TeX. See [Math](math.md).
[`examples/formatting.md`](../examples/formatting.md) exercises all of it;
[`math.md`](../examples/math.md), [`quoted-list.md`](../examples/quoted-list.md)
and [`tab-list.md`](../examples/tab-list.md) beside it show one thing each.
Closed Mermaid fences can show text or PNG diagrams with an explicitly
configured local renderer. See [Mermaid](mermaid.md) for setup and examples.

## Details

- A closing fence can sit up to three columns past the margin or its list
  item’s text column. At four or more columns it stays part of the code.
  The editor uses CommonMark’s four-column tab stops for this check, or
  the configured indent width when that gives a smaller count.
- Shoin tries to keep the same text at the top when rows rewrap or change
  height, as long as the cursor stays in view. This can happen after a resize,
  a split, a measure change or a Mermaid preview. In typewriter mode the
  view follows the cursor’s configured position instead.
- In Visual mode the whole selection renders raw, so you never operate on
  markers you can't see. So does the line `:s///c` asks about.
- A search that lands in hidden text, such as a link's address or a `**`,
  shows that line's source until the cursor leaves the line or the text
  changes. A search with a line offset, such as `/word/+1`, lands at the
  start of a line and shows nothing.
- `f*` does not find a hidden `*`. `t` and `T` stop on the character drawn
  before or after the one found, past any hidden markers.
- A file opens with the cursor on its first drawn character, so on
  `# Title` the first `x` deletes the `T`.
- A `j` or `k` that lands on a hidden character moves to the next one that
  is drawn, and keeps its column for the next line.
- An `![[embed]]` shows its `![[…]]` line in Insert mode, never the
  embedded text, which belongs to another file. See [Notes](notes.md).
- A display math block counts as one line in Insert mode and in Visual: the
  cursor on any of its lines, or a selection touching it, shows all of it
  raw. When it isn't laid out, and why, is on the
  [Math](math.md#when-a-block-is-not-laid-out) page.
- On a drawn block's row in Normal mode, `w` and `e` go to the next row or
  line and `b` to the one before; `h`, `l`, `0`, `$` and `f` stay on the row.
  `Ctrl-d`, `Ctrl-u`, `H`, `M` and `L` land on drawn rows, and `zt`, `zz`
  and `zb` place the row the cursor is on.
- A `d`, `c` or `y` with a motion that leaves a drawn block (`dj`, `dk`,
  `d}`, `dG`) takes whole blocks, and so does a `dj` from the line above
  one. A motion or text object that stays within it (`dw`, `d$`, `ciw`) is
  refused, and so are `gU` and `gu`. A characterwise register doesn't paste
  onto a drawn row; a linewise one goes after the block, or before it with
  `P`.
- Table rows are editable text. `x` deletes a character in a cell and `dd`
  deletes one row.
- Table rows never wrap. A row wider than the pane stays on one line and is
  clipped at the edge. Shoin lines the columns up in the file when you
  leave Insert, or on `ga`. See [Writing](writing.md#writer-verbs).
- A list inside a blockquote draws as the same list outside it, after one
  bar per `>`: the same bullet at each depth, the same indent guides, and
  the same hanging indent when an item wraps. The space after the last `>`
  belongs to the marker. A tab there is the marker's space plus
  `tab_width` − 1 columns of indent, as the list commands count it (see
  [Editing](editing.md)), and the text after it starts at the tab's stop,
  where it appears in Insert mode.
- Styles nest. Emphasis, code spans and highlights inside a link's text are
  styled in the link's colour, and a link inside emphasis
  (`**see [docs](u)**`) is drawn as a link in the outer style, its address
  hidden.
- With `layout.stable_gutter` on (the default), a line's text stays in
  place when the cursor reveals its block markers: heading `#`s, quote `>`s,
  list markers, task boxes and indent guides come back to the left of the
  text, into the margin if need be. Inline markers take space in the text
  column, even at the start of a line: `**Note:**` reveals at the text column, so `Note` moves
  two cells right, and a line that starts with math shows its LaTeX from the
  text column. Off, every revealed line starts at the text column.
- A compact quote such as `>>- a` or `>>text` draws like a spaced one, and
  with `layout.stable_gutter` on its text stays in place too.
- `layout.conceal = false`, `:set conceal off` or `<leader>c` turns concealment
  off entirely.
- To see every line concealed, the cursor's too, open the page read-only:
  `shoin -R` or `:view`. `shoin -p` prints that same view to the terminal.
  See [Reading](reading.md).
- Why the source shows only where you edit: [Design notes](design.md#the-source-shows-where-you-edit).
