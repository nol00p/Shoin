# Mermaid previews

Shoin can preview closed `mermaid` fences as text diagrams in the terminal.
Flowcharts (`flowchart` and `graph`) and sequence diagrams
(`sequenceDiagram`) are the main preview examples. Class, state, ER, Gantt,
and pie diagrams were [smoke-tested](../examples/mermaid/families.md) in text
and PNG with Merman CLI 0.11.0.
Shoin passes other families through to Merman. Their output depends on the
installed Merman version.

<p align="center">
  <img src="media/mermaid.gif" alt="A note with a flowchart and a sequence diagram drawn as text; the cursor moves over the flowchart, Insert mode shows its Mermaid source, and a message added to the sequence diagram appears in it on Esc" width="800">
</p>

<p align="center">
  <img src="media/mermaid-pictures.gif" alt="A note with a state diagram and an ER diagram drawn as pictures; the cursor moves over the state diagram, Insert mode shows its Mermaid source, and a field added to the ER diagram appears in the picture on Esc" width="800">
</p>

## Enable previews

Download the prebuilt Merman CLI for your platform, unpack it, and put
`merman-cli` on your PATH. Shoin was tested with Merman CLI 0.11.0.
Merman CLI 0.9.4 and later accept the renderer flags Shoin uses. For example,
0.10.0 can render pie charts as PNGs, while pie text previews need 0.11.0.
[Merman CLI 0.11.0 downloads](https://github.com/Latias94/merman/releases/tag/v0.11.0#download-merman-cli-0110)

Add this setting to the existing `[markdown]` section of your trusted Shoin
config, usually in `~/.config/shoin/input.conf`.

```toml
[markdown]
mermaid_renderer = "merman-cli"
```

Use a bare name from PATH, an absolute executable path, or a `~/` path
under your home directory. Shoin warns about relative paths and leaves the
renderer off. It passes the fence body to the configured local executable.
Omit the key or set it to `""` to turn previews off, which is the default.
Shoin accepts this setting from user config or a path selected explicitly with
`--config` or `SHOIN_CONFIG`. A config discovered automatically in the working
directory cannot enable an executable.

## Try a preview

Open [the demo](../examples/mermaid/README.md) in read-only mode from the Shoin
checkout. The explicit config path selects your user config even when the
checkout has its own `shoin/` directory.

```sh
shoin --config "${XDG_CONFIG_HOME:-$HOME/.config}/shoin" -R examples/mermaid/README.md
```

In Normal mode `j` and `k` move over the drawn rows. Press `i` to see the
whole fence and edit it, then `Esc` to see the diagram again.
A Visual selection that touches the fence, a search that lands in the fence
or a substitution confirmation that touches it also reveals the source.
Turning concealment off shows the source as well. A text diagram that is
too wide ends each clipped row with `…`. When a preview fails or times out,
a row in the theme’s error colour explains why. A missing
executable shows an installation hint. Styled `--render` output waits briefly
for previews. Redirected plain output uses the Mermaid source.

At most 32 diagrams render at once, and split panes share that limit: each
pane gets an equal part of it (16 each with two panes), counted from the top
of the pane. Fences past a pane's part show their source until scrolling
brings them nearer its top. In read-only mode, a search that lands inside a
diagram shows its source with the match highlighted. Scrolling away, or Esc,
shows the diagram again.

## Show diagrams as images

Set `mermaid_graphics = true` in the same `[markdown]` section to prefer PNG
on terminals with Kitty or iTerm2 graphics support. Shoin uses text while the
image is being generated, when graphics are unavailable, or when the diagram
cannot fit as an image. The fenced source remains available if neither preview
works. PNGs fit within the text column and the pane height minus two rows.
They resize with the pane and stay at or below natural size. If a PNG would
shrink below about a third of its natural width, Shoin uses the text preview.
Styled output sent to a pager uses text previews clipped to the terminal
measure. PNG diagrams have a white background, including on dark themes.

Mermaid previews also work inside expanded note embeds. Use `:embed full` to
enable expansion for the current session. Open the linked note to edit its
Mermaid source.

## Export diagrams

With `mermaid_renderer` configured, Shoin renders diagrams in HTML and PDF
exports. HTML embeds self-contained PNGs and works offline in
a browser. PDF uses the configured Merman CLI to create PNGs and passes them
to Pandoc. PDF still requires a Pandoc layout engine such as Typst.
You can keep editing while an export runs.

Failed diagrams stay as source. The export diagnostic gives the count and
the first affected line in the flattened Markdown. Markdown and plain text
exports always keep Mermaid source. Exported diagrams work independently of
terminal graphics support.

## Details

- A preview render gets two seconds. A diagram that runs out of time shows
  `Mermaid render timed out` and is not tried again until you change the
  fence or reload the config (`:reload`). A missing renderer is tried again
  every few seconds, so installing it takes effect without a restart.
- Shoin stops its renderer processes when it exits. On Linux they also stop
  if Shoin is killed. On macOS a renderer left by a killed Shoin runs until
  it finishes on its own.
- Shoin checks PNG chunk types, CRCs, and size limits. The configured renderer
  can still produce corrupt compressed pixels with matching CRCs. Browsers,
  terminals, and PDF engines decode the pixels.
- The [stress fixtures](../examples/mermaid/stress.md) cover a cyclic branch,
  a long Unicode label, and nested sequence frames.
