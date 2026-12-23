# Files

Shoin saves atomically where it can, never autosaves unless you ask, and
never quietly overwrites changes made by something else. If it crashes or is killed with
unsaved work, that work goes to a recovery file. When a file changes on disk while
you have unsaved work, `:diff` lets you merge the two.

## Saving

`:w` writes atomically: the text goes to a temporary file beside the target, is
fsynced, and is renamed over it, so a crash mid-save leaves the original
intact. If the file changed on disk since Shoin read it, the write is refused —
`:w!` is how you say you meant it.

A few files are written in place instead, because a rename would harm them or
cannot reach them: a file with several hard links, someone else's file, and a
file in a folder you cannot write to. Where the folder allows it, a backup of
the original sits beside the file until the new text is safely written.

Use `ZZ` or `:x` to save only if the buffer changed, then close it
like `:q`, even in a split. `:wq` always writes. To save every
modified buffer and quit Shoin, use `:wqa` (`:wqall`, `:xa`, `:xall`).

## Autosave

Autosave is off by default. Turn it on and it writes every modified, named
buffer on a timer:

```
  :set autosave                     on, every 3 minutes
  :set autosave_interval=1          1 to 5 minutes
  :set autosave off                 back to explicit :w only
```

```toml
[editor]
autosave          = true
autosave_interval = 3     # minutes, 1–5
```

It keeps the same guard as `:w`: a file something else has written is left
alone and named on the status line, never overwritten while you weren't
looking.

## When something else edits the file

Shoin watches the files you have open, when the terminal regains focus and
once a second besides. What happens depends on one question: **do you have
unsaved changes?**

- **You don't.** The file wins and the buffer takes its changes, as a single
  undo step, so `u` gives back what was on screen.
- **You do.** Nothing is touched. The filename gets a ⚠ on the status line and
  waits for you:

```
  :diff      merge the two versions, difference by difference
  :w!        keep mine — write over what changed on disk
  :revert!   take theirs — re-read the file, discarding my changes
```

## After a crash

If Shoin dies with unsaved work after a crash, a `kill` or the terminal
window closing, each modified buffer is written to a recovery file beside its
file, and the paths are printed once the terminal is back:

```
  notes.md                  your file, as last saved
  notes.md.shoin-recover    the text you had not saved
```

Opening `notes.md` again says the recovery file is there. Nothing applies it
for you: compare the two (`diff notes.md notes.md.shoin-recover`), keep what
you want, and delete the recovery file.

A recovery file is never overwritten. If Shoin dies again before you looked at
the first one, the next goes to `notes.md.shoin-recover-2`, then `-3`, and
opening `notes.md` names them all, newest first.

## Merging with :diff

`:diff` lines your buffer up against the file, row for row, with a filler bar
wherever one side has no line. Every difference is set to **live**, **file**
or **both**, and the divider points at whichever wins:

```
  live — in the editor             │ file — on disk
  # On attention                   │ # On attention
                                   │
  A draft paragraph                │ A draft paragraph
 ~my edited line                   ◀~their edited line     ← live wins here
 ┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄◆+their added line      ← both are kept
  tail                             │ tail
```

```
  n / p    move between differences
  Tab      cycle this one:  live → file → both
  l f b    set every difference to live / file / both
  w        commit the merged text and write it
  q  Esc   abort
```

The losing side is struck through, so the document you're about to get reads
straight down the screen. **Nothing is written until `w`**, so `q` is a real
abort, and the commit lands as a single undo step. `both` keeps the editor's
version and then the file's, in the order shown on screen.

## Details

- If a write fails, `:wqa` still tries the other modified buffers. Shoin
  shows the first error and keeps all buffers open. Successful writes stand.
  Give an unnamed draft a name with `:w path`. Use `:wqa!` to force writes
  in read-only mode or overwrite outside changes.

- Saving through a symlink writes the file it points to rather than replacing
  the link. A link to a missing file creates that file and keeps the link, as
  Vim does; a loop of links, or a link into a missing folder, is an error.
  `:w other.md` onto a broken link says so, and `:w!` creates the file it
  names.
- A file opens in one buffer however it is named: `n.md`, `./n.md`,
  `sub/../n.md`, the tree's path and a symlink to it all switch to the same
  buffer. Renaming or moving it in the tree takes the buffer along.
- `:w other.md` writes a copy and keeps you on this file, as in Vim: the next
  `:w` still saves here. `:saveas other.md` moves the buffer to the new file,
  and its styling follows the new extension. A hard link or symlink to the
  current file counts as that same file for either command. Overwriting
  another existing file requires `!`.
- A `.tex` file opens as TeX source: highlighted, with no Markdown preview
  and no Markdown verbs. See [TeX files](tex.md).
- A typed path starting with `~/` is in your home folder, in `:e`, `:w`,
  `:saveas`, `:export` and the tree's create and move prompts.
- `:wq other.md` saves the buffer as `other.md` and quits, like `:saveas`.
- Text piped in (`git show HEAD:examples/formatting.md | shoin`) opens with no filename
  until `:w name.md` gives it one. See [Reading](reading.md#from-a-pipe).
- A buffer with no filename yet is skipped by autosave, and the autosave clock
  restarts on every write.
- When autosave can't save a file because someone created it after you
  opened it missing, it says so once; `:w` says it each time and `:w!`
  overwrites it.
- A `touch` that changes no bytes is ignored, a file still being written is
  left for the next check, and a file that was deleted leaves the buffer alone
  — `:w` recreates it.
- `:set autoreload off` stops taking outside changes automatically; `:revert`
  still does it on request.
- In read-only mode, outside changes and `:revert!` still come in, and
  `:diff` still shows the two versions, but its `w` writes nothing. The
  view stays open with your choices set; `W` leaves read-only mode and
  writes them.
- Written in place, every hard link sees the new text, and someone else's
  file keeps its owner. A file you cannot write is still replaced when its
  folder allows it. If an in-place write fails, the error names the backup
  (`.<name>.<n>.swbak`) that holds the original; in a folder you cannot
  write to there is no backup, and a crash mid-write can leave the file
  half written.
- `trim_on_save` strips trailing whitespace, and `final_newline`
  (`preserve`, `always`, `never`) decides the file's last newline.
  An empty buffer writes zero bytes with every policy, including on autosave.
- In a Markdown file (`.md`, `.markdown`, judged by the name being saved
  to), `trim_on_save` leaves lines inside a fenced code block alone, and a
  hard line break (two or more spaces after text, with text on the next
  line) keeps two spaces.
- An autosave in Insert mode leaves the line you are typing alone when the
  cursor is in or after its trailing whitespace.
- Writing the current file in read-only mode or when the file is read-only
  requires `!`, even if you type its path. You can still save under a new name.
- A save in read-only mode writes the text untrimmed. Its last newline
  still follows `final_newline`.
- Without a final newline, a save drops only the last one: blank lines at
  the end of the text stay.
- When a save trims a line, the buffer changes the same way, as one step:
  `u` brings the spaces back. After `u`, while there is a change to redo,
  the save changes only the file, so the redo is kept and the buffer stays
  marked modified.
- The last newline is the file's alone, as Vim's `eol` and `fixeol`: a save
  never changes the buffer's lines for it. An empty last line you made in
  a file without a final newline stays a line after `:w`, and `Aq` on it
  then writes `q` as the last line. With `preserve`, a line typed after
  opening an empty file gets a final newline.
- `:revert!` clears the modified mark even when only the final newline
  or line ending changed on disk.
- A recovery file is written on a crash, `SIGTERM` or `SIGHUP` only. A
  normal quit, `:q!` included, writes none. A buffer with no filename, or one
  whose folder refuses the write, goes to
  `$XDG_STATE_HOME/shoin/recover-<pid>-<n>.md` (`~/.local/state/shoin/` when
  `XDG_STATE_HOME` is unset), skipping any `<n>` already taken. Recovery files
  are readable by you only.
- A recovery file holds the bytes `:w` would write with `final_newline =
  "preserve"` and no trimming: the file's line endings, and no final
  newline when the file had none. Copied back over the file, it gives back
  the file's end too.
- A file name too long to take the recovery endings gets a shortened
  recovery name beside it: the start of the name, `~` and a short hash.
  Recovery files 0.2.4 wrote under the full name are still found.
- A new recovery file takes `notes.md.shoin-recover` when that name is free,
  and otherwise the number after the highest one there, even when a lower
  name is free. Opening a file looks for the others only when
  `notes.md.shoin-recover` or `notes.md.shoin-recover-2` is there, so the
  newest is always found.
- A recovery file is written in full under a name ending `.partial-<pid>`
  (`notes.md.shoin-recover.partial-<pid>`, or `recover.partial-<pid>` in the
  state folder) and given its name when complete: if Shoin is killed during
  the write, the `.partial` file is all that is left, never a recovery file
  that is missing its end.
- A `.partial` file left beside a file is named, as cut off part way, when
  you open that file. One in the state folder belongs to no file, so Shoin
  names it with its folder once per session, after any notice about the
  files you opened. Nothing deletes a `.partial` file that may hold the only
  copy of your text. In a folder you can write to but not list, a `.partial`
  file is not found.
- Only a newline ends a line. A form feed, a lone `\r` or a Unicode line
  separator (U+2028) stays inside its line and is saved as it was. A form
  feed, a lone `\r` and other control characters show as nothing on screen.
  A line separator or paragraph separator (U+2029) shows as a dim `↵`, one
  cell wide, so the cursor can rest on it.
