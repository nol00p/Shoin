# Notes

<p align="center">
  <img src="media/transclusion.gif" alt="An essay built from embedded notes, followed and edited with gf" width="800">
</p>

Write atomic ideas as separate files and compose them by ordering links.
`[[note]]` is a link, `![[note]]` embeds the note's text, and `gf` follows
either one — creating the note if it doesn't exist yet.

```markdown
# On attention

![[fragments/attention-is-scarce]]
![[fragments/the-cost-of-switching]]
![[fragments/what-i-actually-do]]
```

It's Obsidian syntax, so a vault stays portable — and moving a section becomes
`dd` `p`.

## Links and embeds

| Written | Pulls in |
|---|---|
| `![[note]]` | the whole note |
| `![[note#Heading]]` | one section of it |
| `![[note#^blockid]]` | one block |
| `[[note]]` | nothing — a plain link, styled |

`:embed` chooses how much of each embed to show on screen:

```
  :embed none     leave the link as written (the default)
  :embed short    the note's own text, in a box
  :embed rec      …and whatever it embeds, recursively
  :embed full     rec with no box — reads as one document
```

A bare `:embed` toggles off and back to the mode you last used. To write the
finished document out, see [Export](export.md).

## Following a link

`gf` opens whatever the cursor is on: a `[[note]]`, an `![[embed]]`, or the
path in a `[text](note.md)`. A `#Heading` or `#^blockid` lands on that line
rather than at the top of the note, and a name that several notes answer to
opens the finder.

**A link to a note that doesn't exist yet creates it**, empty, on disk. In a
vault you write the link first and the note second: `[[tomorrow]]` is how
tomorrow's note gets started.

`Ctrl-^` goes back to the note you came from, and again to return. It's the way
back out of a link, and how you read two notes against each other.

`gx` hands the target to the desktop instead: a URL to the browser, an
`![[photo.png]]` or a `[paper](x.pdf)` to whatever opens those. It never
creates anything.

## Pictures

`![[photo.png]]` embeds an image the same way `![[note]]` embeds a note: png,
jpg, gif, webp and bmp, found by the same rules. An image embed reserves a box
the shape of the picture, captioned with its name and pixel size. **In a
terminal that can draw pixels — kitty, Ghostty, WezTerm, iTerm2 — the picture
itself is drawn there.** Everywhere else, including inside tmux, the box and
caption stand in for it.

Text after a `|` is the picture's alt text: `![[barn.png|A red barn]]` is
captioned `A red barn · 640×480` instead of with the file's name.

<p align="center">
  <img src="media/images.gif" alt="A note with a bar chart drawn in it. The picture stays drawn under the cursor and i shows the raw ![[words.png]] link in its place; going to the end brings a second picture into view; a line typed above the chart pushes it down a row and it stays drawn" width="800">
</p>

`shoin -p` draws pictures too, when it prints a note into such a terminal.
See [Reading](reading.md#print-a-note).

## Worked examples

- [`examples/transclusion/`](../examples/transclusion/) covers every link
  form, including one that deliberately doesn't resolve.
- [`examples/images/`](../examples/images/) embeds one picture four ways.

## Details

- `:embed full` uses the whole measure for embedded text and pictures,
  including when `transclude.border` is on. Styled text and links keep
  their styling as they wrap inside expanded notes.
- An embed stays drawn under the cursor in Normal mode: `j` and `k` step
  through its rows, and `dd` or `yy` takes its `![[…]]` line. Insert mode
  shows that line raw, as `**bold**` does. Embedded text belongs to another
  file, so it can't be edited from here.
- An embed shows its note as last saved, including a note `gf` just created.
- `gf` follows a link inside emphasis (`**see [docs](u)**`) too.
- Only notes are created by `gf`. A dead `[chart](out/chart.pdf)` or
  `[[report.pdf]]` is reported, not invented.
- A bare `![[diagram]]` finds `diagram.png`, but prefers `diagram.md` if both
  exist, since that's the one you can edit.
- A link looks beside the note first, then by name anywhere under the search
  root, ignoring case. A name several notes answer to is an error that lists
  them.
- A dot in a name is part of it: `[[2024.01.15 meeting]]` finds
  `2024.01.15 meeting.md`, and `gf` creates that file when it is missing.
  An extension you write is kept, so
  `![[diagram.png]]` never falls back to `diagram.md`.
- Folders in a link narrow the search: `[[archive/todo]]` matches only a
  `todo.md` inside an `archive` folder.
- `SHOIN_IMAGE_PROTOCOL=kitty|iterm|none` overrides the terminal detection.
- With the kitty graphics protocol (kitty, Ghostty) only PNG pictures are
  drawn; a JPEG or GIF keeps its box and caption. The iTerm2 protocol
  (iTerm2, WezTerm, VS Code) draws PNG, JPEG and GIF. A WEBP or BMP picture
  gets its box and caption in every terminal, never its pixels.
- A picture cut off by the top or bottom of the screen shows the part that is
  on screen with the kitty protocol. With the iTerm2 protocol, its box shows
  an outline and its caption until the whole picture is on screen again,
  with "shown once it is all on screen" in the middle, or "too tall to show
  on this screen" when the text area is shorter than the picture.
- A cycle of embeds is a hard error naming the loop, and an unresolved link
  leaves a visible placeholder rather than a silent hole in your export.
- After the `|`, a size (`![[barn.png|200]]` or `|200x100`) is ignored, not
  alt text: the picture fills its box as usual and the caption keeps the
  name. On a note, `![[note|Title]]` shows the note as `![[note]]` does.
- A caption too long for the box ends in `…`.
- In an export, an embedded picture becomes `![name](path)`, or
  `![alt text](path)` when it has some, with the path
  relative to the exported note's folder when the picture is inside it and
  absolute otherwise. A path with a space or a parenthesis is written in
  `<…>`.
- An embedded note's front matter is left out of an export, whatever its line
  endings.
- The `[transclude]` settings set the search root, recursion depth, how far
  embedded headings are demoted, and whether embeds get a border.
