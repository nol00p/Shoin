# Design notes

Why Shoin works the way it does. None of this is needed to use it.

## The source shows where you edit

> A line you type into, or select, is rendered 1:1 with its source.
> Every other line may conceal its markup, the cursor's in Normal mode too.

That restriction is what keeps the editor honest. You read the finished text
while you move around, and type into exactly what is in the file. Insert
mode and a Visual selection never act on a marker you can't see. In Normal
mode the cursor moves over the drawn text and never rests on a hidden
character, so a click and a motion land on what you see. The same rule is
why embedded text can never be edited by accident: entering Insert shows
the source of the embed, not the text it draws.

Earlier versions showed the cursor's line as source in every mode.
`layout.reveal = "cursor"` keeps that.

## No permanent interface

No menu bar, no always-on file tree, no tab strip, no standing status line.
Every panel answers to a key that both opens and closes it, so chrome appears
when you call it and leaves when you're done.

## The config is one command, not automatic

Installing doesn't write a config, and neither does the first launch. `cargo
install` has no post-install hook, and a build script may only write to
`OUT_DIR` — it also runs in CI, in sandboxes and on cross-compiles, often as
another user. Writing a config at startup instead would mean the editor
writing to your home folder without being asked, which is the same rule that
keeps it from autosaving your documents. So it is one command, and it refuses
to overwrite a config you already have.

It is also optional. The shipped key bindings are compiled in and sit under
whatever config you have, so a fresh install works without writing anything.

## Saving documents

Autosave is off by default, because a writing tool shouldn't make writes you
didn't ask for. When you turn it on, it keeps the same guard as `:w` and never
overwrites a file something else has changed.

Shoin saves [command and search history](reference/commands.md#history)
separately in its state folder.

## Never pick between two versions

When a file changes on disk and you have unsaved changes, Shoin does nothing
at all until you choose. An editor must never quietly pick between two
versions of your work. `:diff` exists so that choosing is easy rather than
skipped.

## gf writes the note to disk

In a vault you write the link first and the note second. Creating the note on
disk, rather than in a scratch buffer, means every other note that points at
that name resolves from then on. Only notes are created this way; a dead link
to a PDF is reported, not invented.

## No pictures in tmux

Inside tmux or screen, an image embed shows its box and caption rather than
the picture. A multiplexer doesn't pass the picture's escapes through
reliably, and a half-drawn image in a pane is worse than none.

## Markdown, text and TeX

Shoin edits Markdown, plain text and [TeX](tex.md). It highlights fenced
code for reading but provides no language tooling.
