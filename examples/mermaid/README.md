# Try Mermaid in Shoin

This README has two diagrams you can preview and edit, plus one in an
embedded note.

## Start Shoin from the checkout

Run these commands from the repository root. Install `merman-cli` on PATH
first, or set `MERMAID_RENDERER` to its absolute path. Without either,
the commands stop with a message before building anything.

```sh
renderer=${MERMAID_RENDERER:-merman-cli}
if ! command -v "$renderer" >/dev/null; then
    echo "Install merman-cli first or set MERMAID_RENDERER." >&2
else
    config=$(mktemp -d /tmp/shoin-mermaid-demo.XXXXXX)
    printf '[markdown]\nmermaid_renderer = "%s"\nmermaid_graphics = true\n[layout]\nconceal = true\n[transclude]\nembed = "full"\n' "$renderer" > "$config/input.conf"
    cargo run --target-dir target/mermaid-demo -- --config "$config" examples/mermaid/README.md
fi
```

`cargo run` builds and runs Shoin from this checkout, with a separate
build directory for the demo. The temporary config prefers PNG previews
on terminals with graphics support. Add `-R` after `"$config"` to open
read-only from the start.

## What to try

- Click the flowchart below. Try `j` and `k` to move over it row by row.
- Press `i` to see the fence and `Esc` to draw the diagram again.
- Try `gg`, `/flowchart TD`, then `n`. The second match is inside the
  fence. Press `i` to read it, then `Esc` to return to the diagram.
- `:view` toggles read-only mode.
- `:set conceal off` shows source. Use `:set conceal on` to restore previews.
- `:q!` discards any edits you made to the demo.

If a diagram is too wide, widen the terminal. If the renderer is missing
or reports an error, the source stays visible with a diagnostic.

Try more [diagram families](families.md) or the [stress cases](stress.md).

## Flowchart

```mermaid
flowchart TD
    Start[Draft] --> Review{Ready?}
    Review -->|Yes| Publish[Publish]
    Review -->|No| Start
```

## Sequence diagram

```mermaid
sequenceDiagram
    participant W as Writer
    participant E as Editor
    W->>E: Send draft
    E-->>W: Send feedback
```

## Diagram in an embedded note

The demo config expands the link below. With a different config,
try `:embed full`. Press `i` on the note to see the link and `Esc` to
expand it again.

![[embedded-diagram]]


## Export this demo

With the temporary config above, run `:export html` in Shoin and choose
an output path. In the shell, use the same config to export without
opening the editor.

```sh
cargo run --target-dir target/mermaid-demo -- --config "$config" \
  --export examples/mermaid/README.md --format html \
  --out /tmp/shoin-mermaid.html
```

Use `--format pdf` and a `.pdf` output path if you have Pandoc and a PDF
engine such as Typst.
