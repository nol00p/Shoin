# Editing

<p align="center">
  <img src="media/editing.gif" alt="Editing a draft with ciw, dot-repeat, dap, ci( and list continuation" width="800">
</p>

Shoin's editing is Vim's: modes, operators that take motions and text objects,
counts, registers, undo and `.` repeat. If you know Vim, your hands already
know Shoin; the full list is in the [key reference](reference/keys.md).

## Modes

- **Normal** — move around and run operators. `Esc` always returns here.
- **Insert** — type text. Enter it with `i` `a` `I` `A` `o` `O`; leave with
  `Esc`, `Ctrl-c` or `jk`.
- **Visual** — select text: `v` by character, `V` by line, or drag the mouse.
- **Command** — the `:` line, with `Tab` completion (see
  [The command line](#the-command-line)). **Search** — `/` forward, `?`
  backward.

In Normal mode, `ZZ` saves the current buffer if it changed and closes the
pane or buffer. `ZQ` discards changes like `:q!`. To save all modified
buffers and quit, use `:wqa`.

## Getting around

```
  h j k l / arrows   move             i / a        insert / append
  w b e              by word          o / O        open a line below / above
  0 ^ $              line start/end   x            delete a character
  gg / G             top / bottom     dd yy p      delete / yank / paste
  { }                by paragraph     .            repeat the last change
  u / Ctrl-r         undo / redo      / ? n N      search
```

## Operators, objects and counts

Operators take motions, text objects and counts the way you'd expect: `d2w`,
`ciw`, `ya(`, `>ip`, `gUiw`, `2d3w` (counts multiply, so that deletes six
words). Doubling an operator acts on the whole line: `dd`, `cc`, `yy`.

Text objects work after an operator or in Visual mode: `iw`/`aw` for a word,
`is`/`as` a sentence, `ip`/`ap` a paragraph, `i"` inside quotes, `i(` `i[`
`i{` `i<` inside brackets (which may span lines).

On a rendered line, motions skip hidden markers and link addresses. On
`**bold** word`, `x` on the `b` leaves `**old** word`. From the same spot
`dw` takes the whole word with its markers, and `yw` followed by a paste
keeps it bold. `s` removes the character under the cursor and enters Insert.
See [Live preview](live-preview.md) for drawn blocks and tables.

## Lists

A list item is a text object too. `al` is the item with its continuation
lines and everything nested under it, `il` is the item without its sub-items,
`aL` is every item at the same level, each with its sub-items, and `iL` is
the item under the cursor through the last item at its level. So `>al`
nests an item under the one above it and takes its sub-items along, `<al`
brings it back out, `dal` deletes the whole item, `>aL` indents a whole
nested level at once, and `diL` deletes the rest of a list.

`Alt-j` and `Alt-k` move the item under the cursor past the next or previous
item, its sub-items travelling with it; `3 Alt-j` moves it past three. An
item never leaves its list this way: at the first or last item the move is
refused, and `<al` is how it moves out. In Visual mode, `Alt-j` and `Alt-k`
move every item the selection touches as one block, and the selection stays
on it for the next press.

Numbered lists stay in sequence: when an item moves, or moves into or out of
a `1.` `2.` `3.` list, the numbers of each list it touched are rewritten, in
the same undo step. Bullet lists are never changed. Turn this off with `list_renumber = false`
in `[editor]`. Renumbering never re-indents the lines under an item, which
matters once a list reaches `10.`: see Details for how to write long
numbered lists so other tools read them as Shoin shows them.

`:fixlist` re-indents the list under the cursor so that GitHub, pandoc and
export read it the way Shoin shows it: whatever sits under an item moves to
the column where the item's text starts, taking its own sub-items along. It
only runs when you ask, on the whole list around the cursor, as one undo
step. In Visual mode it re-indents every list the selection touches, still
as one undo step. To put it on a key, bind `fix_list` under `[keys.normal]`.

A list inside a blockquote (`> - a`) works the same way: every command
above, `Tab`, and `Enter`, which continues `> - a` with `> - `. The `>`
markers stay as written.

In Insert mode, `Tab` and `Shift-Tab` do the same as `>al` and `<al` on an
item's line, so `Enter`, `Tab`, and typing starts a sub-item.

An indent that would break the list is refused with a message and changes
nothing (see Details). Each command is one undo step and `.` repeats it.

## Registers

`"ayy` yanks into register `a` and `"ap` pastes from it; `"A` appends to it.
`"0` holds the last yank, which a delete never overwrites, and `"1`–`"9` are
the delete ring, newest first. `"+` is the system clipboard — see
[Clipboard](clipboard.md).

## Search and replace

Type `/` to search forward or `?` to search backward, then enter a Vim
pattern. Matches are highlighted. `n` continues in the same direction and
`N` goes the other way. `*` and `#` look for the word under the cursor.
Use `/pattern/e` to land at the end of a match or `/pattern/+1` to land one
line below it.

Both directions share a search history. Type `/foo` and press `Up` to
recall the last search starting with `foo`. Use `:history /` to see the list.

`:%s/old/new/g` replaces every match in the file. Leave out `%` to work on the
current line, or use a range such as `:3,7s/old/new/`. With no `g`, each
addressed line contributes its first match. An optional count starts at the
last line of the range. `:s#a/b#c#` uses `#` as the separator, and
`:s/old/new` leaves off the final separator.

Add `c` to confirm each match. `y` replaces it, `n` skips it, `a` replaces
the rest, `q` or `Esc` stops, and `l` replaces this one and stops. One `u`
reverses all the replacements. `n` as a flag counts matches without
editing, including in read-only mode. Use `i` to ignore case, `I` to match
case, and `e` to suppress a missing-pattern error.

`:s`, `:&`, and Normal `&` repeat the last substitution without flags.
`:&&` keeps the last flags. `g&` applies the last replacement and flags to
the last search pattern across the document. In `:s//new/` an empty
pattern uses the last search. A substitution also sets the pattern for `n`.

## The command line

`:` opens the command line. `Tab` completes the word you are typing: a
command's name, a path after `:e`, `:w`, `:saveas`, `:wq` and `:x`, an option or
its value after `:set`, a topic after `:help`, an open buffer after `:b`, and
the values `:focus`, `:align`, `:embed`, `:number`, `:history` and `:export` take. `Tab`
again puts in the next match and `Shift-Tab` the one before; past either end,
the line goes back to what you typed. The hint bar lists the matches. Every
command is in the [command reference](reference/commands.md).

Press `Up` for an older command and `Down` for a newer one. Type `:set`
first to recall only commands starting with `set`. Going past the newest
match restores what you typed. The same keys work in `/` and `?`.
`Ctrl-p` and `Ctrl-n` ignore the prefix. While Tab completion is active
they cycle through the matches instead.

`:history` lists commands and `:history /` lists searches. Shoin keeps up
to 1,000 of each across sessions and merges them on exit. See
[History](reference/commands.md#history) for the file and what it stores.

A number goes to that line: `:42` is `42G`, and `:$` is the last line. Both
keep the cursor's column, as `G` does. `:+3` and `:-2` count from the
cursor's line, and `:$-1` from the last.

A range before a command names the lines it works on: `:3,7d` deletes lines
3 to 7, `:.,+2y` yanks the cursor's line and the two below, and `:%>`
indents every line. `:` from Visual starts the line with `'<,'>`, the
selected lines.

```
  :d   delete, as dd          :m {line}   move below a line; :m 0 is the top
  :y   yank, as yy            :t {line}   copy below a line
  :> :<  indent · outdent     :3,7w path  write only those lines
```

Without a range each works on the cursor's line. `:fixlist` takes a range
too. The [command reference](reference/commands.md#lines) has the rest.

## Insert mode

`Enter` continues a list marker or a quote prefix, and ends the list when the
item is empty. On a list item's line, `Tab` nests the item under the one above
and `Shift-Tab` brings it back out, sub-items included, the same as `>al` and
`<al`; anywhere else `Tab` types spaces to the next tab stop, or a tab with
`expand_tab = false`. Set `list_tab = false` in `[editor]` to use this
insertion behavior on list items too. `Backspace` with only spaces or tabs
before the cursor goes back to the previous tab stop. A terminal paste goes in exactly as copied: no
auto-indent, no list continuation, and a `jk` in the pasted text stays text.

## Folding

`zc` folds the list item under the cursor, with its sub-items, into its first
line. On a heading, or in the text under one, it folds the heading's section:
everything up to the next heading of the same or a higher level. The folded
line ends with ` … 5 lines`, the number of lines it hides.

```
  za        fold or unfold here       zR   unfold everything
  zc  zo    fold · unfold             zM   fold every item and section
```

`j` and `k` step over a fold as one line, and so do `Ctrl-d`, `Ctrl-u`,
`Ctrl-f` and `Ctrl-b`.
A search, `G`, `gg` or `:42` that lands inside a fold opens it. Each pane
folds on its own, so two panes on one file can show it folded differently.
Folds last until you quit. They are not saved and don't change the file or
its export.

In Visual mode, `zc` folds every item and section in the selected lines and
`zo` unfolds every fold there. [`examples/folding.md`](../examples/folding.md)
has sections and lists to try it on.

## Scrolling

`Ctrl-e` scrolls down a whole line and `Ctrl-y` up one. The cursor moves
to stay within the margin, keeping its column. The mouse wheel
scrolls three screen rows at a time, even partway through a wrapped line.

`zt`, `zz` and `zb` scroll the page so the cursor's line is at the top, the
middle or the bottom of the pane. The cursor stays where it is.

`Ctrl-d` and `Ctrl-u` scroll half the pane and move the cursor the same
number of rows, so it stays on its screen row. A count sets how many rows
both keys move in that pane, up to its height. Changing the pane's height
resets the step to half a page.

`Ctrl-f` and `Ctrl-b` scroll a page, keeping two lines in view when they
fit, and put the cursor at the top or the bottom of the new one. `H`, `M`
and `L` go to the top, middle or bottom line of the pane without scrolling.
All of them then keep `scroll_off` lines between the cursor and the edge
of the pane, as Neovim does.

## Details

- In a pattern, `.` matches a character, `[abc]` matches a character from
  a set, and `^` and `$` mark line boundaries. Use `*`, `\+`, `\?`, or
  `\{n,m}` for repetitions. `\(...\)` captures a group, `\|` separates
  alternatives, and `\<` and `\>` mark word boundaries. `\n` can cross a
  line break. `\zs` and `\ze` set the returned match's start and end.
- `\v`, `\m`, `\M`, and `\V` switch magic modes. `\c` and `\C` override
  case matching for the pattern. Patterns start case-sensitive by default.
  Pattern back-references and look-around atoms give an error.
- In a replacement, `&` and `\0` insert the match, `\1` to `\9` insert
  captures, and `~` inserts the last replacement. `\u` and `\l` change
  the next character's case. `\U` and `\L` change subsequent characters
  until `\E` or `\e`. Use `\&` and `\~` for literals, `\\` for a backslash,
  `\r` for a line break, and `\n` for NUL. Replacement expressions are
  unsupported.
- Put `&` first in the flags to reuse the previous flags, as in
  `:s/old/new/&`.
- A separator inside `[...]` belongs to the pattern, so `:s/[/]/-/g`
  replaces slashes. Highlighting stops on a line after 50 ms and keeps the
  matches found by then, so a slow pattern on a very long line cannot freeze
  the screen, much as Neovim's `redrawtime` limits it.

- `zc` folds the innermost item or section around the cursor that is still
  open, and moves the cursor to its first line. Pressed again, it folds the
  next one out. A fold inside a closed fold stays closed when the outer one
  opens. An item with no sub-items or continuation lines, or a heading with
  nothing under it, has nothing to fold.
- A section's fold stops before the blank lines in front of the next heading,
  so they stay on screen between the folded sections.
- `dd`, `yy`, `cc`, `>>` and `V` take a closed fold whole, and `3dd` counts
  it as one line. `p` on a folded line pastes below the whole fold.
- On a folded line, `o` opens a line below the whole fold and `O` one above
  it; the fold stays closed. `J` joins the folded line with the next line,
  the first one the fold hides, and the fold stays closed, as in vim. `J` in
  Visual mode joins a closed fold in the selection whole.
- `}` on a folded line starts after the fold, so the blank lines it hides
  don't stop it. A `}` or `{` that lands on a blank line inside a closed fold
  leaves the cursor on the folded line, and the fold stays closed.
- In Visual mode, `zc` works line by line from the top, as vim's does: it
  folds the innermost open item or section around a line, then goes on
  after it. On a line that is already folded it folds the next one out.
  `zo` opens each fold one level. Both end Visual mode and put the cursor at
  the start of the selection. `za` in Visual mode acts at the cursor only
  and keeps the selection.
- A new pane (`:split`, `Ctrl-w v`) starts with the folds of the pane it was
  split from. Lines added or removed in one pane move the folds of every
  pane on that file.
- A Normal-mode edit on a folded line, such as `~` or `r`, keeps the fold;
  Insert mode on it opens it. Lines added or removed above a fold move it
  along. A fold whose first line stops being
  a list item or a heading goes away; changing a heading's level changes how
  far its section reaches.
- Small cursor moves scroll just far enough to keep `scroll_off` rows
  in view on either side. Longer jumps center the cursor. A jump down
  can travel farther than a jump up before the view centers.
  Jumping from the start of the file with `G` fills the pane from above.
  Deleting the last line with `dd` leaves an empty row at the bottom.
  Pressing `G` again keeps that row in view.
  In a ten-row pane with `scroll_off` set to 3, jumping from the first
  line to line 20 shows lines 16 through 25.
- Wrapped lines count by screen rows. Part of a line can show at the
  bottom. When a jump would put only the end of a wrapped line at the
  top, Shoin starts with the next line. Lines taller than the pane and
  drawn blocks can scroll a row at a time.
- In a file longer than the pane, `Ctrl-e` and the wheel can bring the
  last line to the top. The cursor follows it there even with `scroll_off`
  set. Moving along that line or searching within it keeps it on top.
  A wrapped last line starts at its first row if it fits. A drawn
  block scrolls to its last row.
- Moving up, editing, folding or resizing restores the margin. If that
  takes at least half the pane height (rounded down) minus one row, with a minimum of
  two rows, Shoin centers the cursor as Neovim does. Near the end of
  the file it fills the remaining space with text from above. Smaller
  moves restore just the missing rows. With `scroll_off` set to 3 and
  the last line on top, `k` fills a ten-row pane and scrolls back four
  rows in a taller pane of twelve rows or more.
- `zt` and `zb` keep `scroll_off` lines between the cursor's line and the
  edge when possible. A wrapped line is placed whole if it fits. In
  typewriter and read-only modes these keys do nothing.
- `Ctrl-d` stops scrolling when the last line reaches the bottom of the
  pane, then moves only the cursor, down to the last line. `Ctrl-u` stops
  at the first line the same way. With nothing left to move, they do
  nothing.
- `Ctrl-f` can scroll until the last line is at the top. In a ten-row
  pane with `scroll_off` set to 3, `Ctrl-f` from the start shows lines 9
  to 18 with the cursor on line 12, and `Ctrl-d` shows lines 6 to 15 with
  the cursor on line 9.
- `H` at the top of the file goes to the first line, since there are no
  lines above it to keep. Lower down it lands `scroll_off` lines below
  the top. `3H` and `3L` count lines from the top or the bottom. Under an
  operator, `dH` and `yL` reach the top or bottom line itself. `Ctrl-d`,
  `Ctrl-u`, `Ctrl-f` and `Ctrl-b` don't work with an operator.
- The page keys scroll by screen rows. A wrapped line, a laid-out block's
  row and a fold count as their rows on screen. When a page would start
  partway through a wrapped line, the whole line is shown. In typewriter
  mode the page keys move the cursor and the view follows it. In
  read-only mode they scroll the view.
- A folded line that fills the text width has its ` … N lines` cut off at
  the edge of the page.
- A command repeats at most 99,999 times, however many digits you type. A
  count that is a line number (`150000G`) is not limited. A counted paste
  that would put in more than 16 MB is refused with `paste: too large`.
- Which indents are refused: `>al` on the first item of a list or sub-list
  (there is no item above it to nest under), `<al` and `<aL` on a top-level
  item (nowhere to go), and `>aL` when it would put a top-level list 4 or
  more columns in — other Markdown tools, GitHub's included, read that as a
  code block. In a file that nests by 4, a top-level level does not indent
  at all; a nested one always can.
- How far an item moves follows the file, not `tab_width`. `<al` puts it on
  its parent's column. `>al` lines it up with the sub-items it joins, or, when
  the item above has none, nests it by the step of the nearest nested list in
  the file (2 for `- a` / `  - b`). `>aL` and `<aL` move a level by that step.
  Only a file where nothing nests yet uses `tab_width`. With `expand_tab = false`
  a step of whole tabs is written as tabs.
- Outdenting an item from the middle of a sub-list keeps the text in order,
  so the items after it become its sub-items, as in org-mode. `>il` works the
  same way the other direction: the item moves in, its sub-items stay put and
  so belong to the item above.
- Shoin turns on the kitty keyboard protocol, so in kitty, Ghostty, WezTerm,
  foot and Alacritty `Alt-j` always arrives as one key, even over SSH. Other
  terminals need to send Alt as a modifier. In tmux, a quick
  `Esc` then `j`, including leaving Visual mode, can arrive as `Alt-j` and
  move list items when `escape-time` is long (the
  default was 500 ms before tmux 3.5): `set -sg escape-time 10` fixes it, and
  it is the usual advice for Vim in tmux. On macOS, Terminal.app needs "Use
  Option as Meta key" and iTerm2 needs Option set to "Esc+". Or rebind
  `list_item_down` and `list_item_up` in `keys.conf`. `Tab` and `Shift-Tab` are
  `list_indent` and `list_outdent` under `[keys.insert]`.
- Moving swaps the item and the items it passes as two blocks of text; the
  blank lines between them stay where they were.
- In Visual mode, a line touches its innermost item, even partly selected,
  and blank lines touch nothing, unless one sits between two lines of one
  item's own text, where it touches that item. A selection belongs to the
  pane it was made in: moving to another pane, document or the file tree
  ends it. When the selection reaches into sub-items
  and also touches a shallower item, those sub-items stand for their parent,
  so a parent always moves with its children. The items touched have to be
  siblings in one list: a selection across two lists, or across a paragraph,
  is refused.
- Renumbering keeps the number a list starts at, so a list starting at `3.`
  still starts at `3.` after its first item moves away. A sub-list the edit
  creates starts at `1.`. Each item keeps its own `.` or `)`. Only the lists
  the edit touched are renumbered; others in the file stay as written, even
  if their numbers are out of order.
- Going from `9.` to `10.` pushes that item's text one column right, and
  the lines under it stay where they were. GitHub, pandoc and other
  CommonMark tools count a line as part of a numbered item only if it is
  indented at least as far as the item's text, so a sub-list or code block
  that sat at column 3 under `9.` falls out of the item at `10.`. Shoin still
  shows it nested, so this only shows on GitHub or in PDF export.
  `:fixlist` repairs it afterwards. To write numbered lists that survive it:
  - Nest sub-lists, code blocks, `$$` blocks and continuation text by 4
    spaces. That is deep enough for every item up to `99.`, and in a file
    that nests by 4, `>al` keeps doing so.
  - Or write `1.` on every item and set `list_renumber = false`. The
    numbers never change width, and GitHub and export number the items for
    you.
- `:fixlist` moves a sub-item, paragraph, code block, `$$` block or table
  only if it starts left of its item's text, or 4 or more columns past it;
  anything already in between stays, so a list nested by 4 stays nested by
  4 and a second `:fixlist` changes nothing. Top-level items, blank lines
  and unindented "lazy" lines never move. Moved lines are indented with
  spaces, and so is a line whose tabs GitHub would count to another column
  than Shoin does (it puts tab stops every 4 columns, whatever `tab_width`
  says). An item whose move would change how Shoin shows the list (text 4
  columns past the item's text that would turn into a code block at it) is
  left as written with its sub-items, and the message gives its line.
- Inside a list item, a code block, `$$` block, heading or rule counts its
  indent from the item's text, as GitHub does: under `10. ` a code block at
  column 4 is code, and one 4 or more columns past the text is plain text.
  One between the marker and the text, like a code block at column 3 under
  `10.`, is still read as code. HTML export keeps these blocks, and the
  text after them, in their item.
- An item is its line, the lines that continue it (including an unindented
  "lazy" line right after it), and everything indented deeper below it, blank
  lines in between included. A blank line after an item is never part of it.
  An item is nested under the nearest less-indented item above it, the rule
  HTML export uses, so `- a` / `   - b` / `  - c` makes `b` and `c` both
  sub-items of `a`. A switch between `-` and `1.` at one depth starts a new
  list.
- A tab in an indent counts as `tab_width` columns wherever it sits, so
  `\t  - b` is 6 columns in at the default 4. The list commands, the
  bullets, the indent guides and which item a line or code block belongs
  to all count it the same way, and change together when `tab_width` does
  (`:set tab_width=N`, 1 to 16, or `:set ts=N`).
- On screen a tab reaches the next tab stop, every `tab_width` cells from
  the start of the line, as Neovim's `tabstop`: `a\tb` and `abc\tb` both
  put the `b` at cell 4 at the default, and `abcd\tb` at cell 8. Code blocks
  count the same way. Wrapping, the caret, a click, a selection, `j` `k`
  and the line jumps all count it so. A click on any of a tab’s cells
  lands on the tab. A tab-indented item draws as deep as it nests, with its indent guides on the tab's cells, as
  a space-indented one does. A mixed indent nests by the count above but
  draws to the stop: ` \t- b` is 5 columns in for the list commands, and
  its bullet is drawn at cell 4.
- A tab is never split across rows. One that ends on a row's last cell ends
  the row; one that would run past it goes to the next row with the word
  before it. On a wrapped line the stops keep counting from the line's
  start, not the row's.
- A line drawn with its markers hidden counts its stops from the cells it
  draws: `**a**\tb` puts `b` at cell 4, and at cell 8 in Insert mode when
  the `**` markers show. Neovim, with `conceallevel` set, keeps the
  source's stops instead.
  HTML and PDF export, like GitHub, always count a tab as 4 columns: with
  another `tab_width`, a tab-indented list can nest differently there, and
  `:fixlist` rewrites such tabs as spaces. At 4 they agree, except where
  spaces come before a tab (` \t- b`), which GitHub counts to its tab stop
  at 4 and Shoin as 5.
- A list inside a blockquote ends where the quote ends, and lines with more
  or fewer `>` markers are another quote, so `> > - c` is not in the list
  of `> - a`. Commands never add or remove a `>`: when an item moves, its
  text moves and each line keeps the markers it had. A tab after the last
  `>` counts as the marker's space plus `tab_width` − 1 columns of indent.
  A line whose indent changes keeps that tab while the columns after it
  stay the same; otherwise the tab becomes a space. In Visual, `Alt-j` and
  `Alt-k` refuse a selection that leaves the quote. `Enter` on an empty item
  in a quote ends the list and keeps the quote: the line becomes `>` and
  the next one starts with `> `. A quote inside a list item that holds no
  list of its own still belongs to the item.
- `iL` on a sub-item takes that sub-item through the last one at its level,
  and `>iL` nests them all under the item before them, as `>al` nests one.
- `:fixlist` in Visual takes each touched line's whole top-level list, each
  list once, and reports the lines moved and items left across all of them.
  Visual ends as after `>`, with the cursor on the first selected line.
- Shoin's operators and motions are checked against Vim's behaviour, down to
  edge cases such as `dw` on a line's last word, `cw` on a word's last
  character and `d}` stopping at a blank line. The [Changelog](../CHANGELOG.md)
  lists each one.
- `f`, `t`, `F` and `T` take `Tab` and find a tab. `r` then `Tab` replaces
  with a tab, or with `expand_tab` on, with spaces up to the next tab stop,
  as Vim does. A letter and its combining accents count as one character
  for `r`. `r` then `Enter` splits the line, the new line taking the
  indent before the cursor when `auto_indent` is on.
- A count larger than what is left changes nothing, as in Vim: `5rx` with
  fewer than five characters to the line's end, or `2dd`, `2yy`, `2>>`,
  `2cc`, `2<<`, `2guu`, `2gUU`, `2g~~`, `2Y` or `3J` on the last line. Higher up, `5dd` with two lines left
  deletes them both.
- A linewise yank or case change lands on the first line of its range.
  Upward yanks such as `yk`, `ygg` and `Vky` keep the goal column where
  the destination line allows. Without a count, `guu` and `gUU` usually land
  on the first non-blank and can stay where they are if already before it.
  With a count they can keep the original column. `Vgu` and `VU` land at
  the start of the line unless the cursor is above the selection’s anchor.
  Undo and redo of a case change return to where the change landed.
- In a file with no final newline, a new empty last line (`o` then `Esc`,
  `A` `Enter` `Esc`, `p`, `:t $`, a change ending in `Enter`) stays a line
  with the cursor on it, and saving writes it, as in Vim. In Insert, `End`
  keeps to the end of each line `Up` and `Down` reach, as `$` does.
  Insert `Right` and `Delete` stop at the end of the last line.
- `d$`, `y$` and `c$` act on the last character even when the cursor is
  already there. `c$`, `C`, `cl`, `ch`, `c0`, `c^` and `ciw` enter Insert
  on an empty line. `ch`, `c0` and `c^` enter Insert even if the motion
  cannot move. `2C` and `2D` work like `c2$` and `d2$`.
- The indent `Enter` or `cc` lays down goes again when nothing is typed
  after it before `Esc`, `Ctrl-c`, another `Enter` or a move to another
  line, as Vim's `autoindent`. Anything typed keeps it, a space too, and so
  does `Home`, `End` or a move along the line.
- An edit that changes nothing is still a step for `u`, as in Vim: `gUU` on
  a line already in capitals, `~` on a digit, `x` on an empty line. `u`
  and `Ctrl-r` bring the cursor back to it without marking the file
  modified. `>>` on an empty line and `r` with the same character mark it
  modified.
- The escape alias is `input.escape_alias` (default `jk`); set it to `""` to
  turn it off.
- With the mouse on, a drag selects text the way `mouse=a` does in Vim, and
  the wheel [scrolls the page](#scrolling).
  Dragging while in Insert mode gives Vim's `-- (insert) VISUAL --`: an
  operator or `Esc` hands typing back. `:set mouse off` gives selection back
  to the terminal.
- A selection never covers the file's final newline. A drag that starts or
  ends on the empty line after it stops at the last character, so `gb`,
  `d` or `y` act on the text only.
- A click into another pane while in Insert mode ends the insert there, as
  `Esc` would, but leaves the cursor where it is. Typing goes on in the pane
  clicked into as a new insert: `u` in each pane takes back that pane's
  typing only, and `.` repeats the last of the two. A key that switches
  documents in Insert mode (one bound in `[keys.insert]`) ends the insert
  the same way, in Normal mode.
- `:u`, `:undo`, `:red` and `:redo` work as well as `u` and `Ctrl-r`.
- `.` repeats the last change in the document you are in now, wherever it
  was made. Keys that switch documents or panes (`:bn`, `:e`, `gf`, `Ctrl-^`,
  `:bd`, the `Ctrl-w` keys) are never the change, even when they are refused,
  and in Visual mode they end the selection, as in Vim. `3.` repeats the
  change with a count of 3, and so does every `.` after it. `.` in Visual
  mode does nothing. A change made on a dragged selection repeats over as
  much text from the cursor: as many characters, or as many lines down to
  the same column.
- After `$`, `j`, `k`, `G`, `gg`, `:42` and the paging keys go to the end
  of each line they land on, long or short, as in Vim, and so does a
  selection started there. A move along the line, an edit, a yank or
  leaving Visual mode ends that. Scrolling with `Ctrl-e`, `Ctrl-y` or the
  wheel keeps it. So do `&`, `:&&` and a bare `:s`, which then end on the
  last character of the line they changed; `:s` with the `c` flag keeps
  the column `j` was keeping unless you answer `a`.
- In Visual mode `$`, `l` past the last character, and `j` or `k` onto a
  line shorter than the column they keep, put the cursor on the line break,
  as in Vim, so `v$d` deletes the line's end and its line break, joining the
  next line on. `p` and `P` replace the line break too. A selected line
  break is drawn as one selected cell after the line's text.
- A search match that takes a line break (`/b\n`, `/\n`) is drawn with one
  highlighted cell after the line's text, on its last row, and so is the
  match `:s///c` asks about. An empty line's break is its one cell, and the
  last line's break matches even in a file that does not end in one, as in
  Vim.
- `>>`, `<<`, `>` over a motion or in Visual, `:>` and `:<` work out each
  line's whole indent, a tab reaching its tab stop, move it by `tab_width`
  and write it anew, as Vim does: all spaces with `expand_tab`, otherwise
  tabs and then spaces. So `>>` on a tab-indented line puts 8 spaces before
  the text at the default 4. A line of only spaces and tabs shifts too;
  only an empty line is left alone. On a list item or a line of one, a tab
  in the old indent counts as `tab_width` columns wherever it sits, as the
  list nests by, so items shifted together keep their nesting: ` \t- c`
  (5 columns) under `    - b` stays one column deeper, and ` \t- c` alone
  goes to 9 spaces with `>>` where Vim gives 8. The list shifts (`>al`,
  `<al`, `Tab` in Insert on an item) write the new indent the same way.
- In Normal mode the cursor on a tab is drawn on the tab's last cell, as in
  Vim; in Insert mode it is drawn on the first, where typing goes. In Visual
  mode it is on the last cell when the cursor is after where the selection
  started, and on the first otherwise.
- `Tab` with `expand_tab` types as many spaces as reach the next multiple of
  `tab_width`: after `abc` at the default 4, one space. `Backspace` in the
  indent takes it back to the multiple before; anywhere else it deletes one
  character.
- Every key can be remapped, including whole verbs — see
  [Configuration](configuration.md#key-bindings).
