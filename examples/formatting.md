# Shoin

A no-clutter terminal Markdown editor. This file exercises the block
styling — headings, lists, quotes, tables and fenced code. Open it
to see concealment at work. In Normal mode even the line under the
cursor shows the finished text. Press `i` to see its Markdown, then
`Esc` to see the finished line again.

## Headings cascade through six colors

### Third level
#### Fourth level

## Lists and tasks

- a plain bullet
- adding a new one
- another one
    - a nested item, indent-guided
* a star bullet
1. first ordered
2. second ordered

- [ ] an open task
- [x] a finished task

## Inline styling

This paragraph has **bold**, *italic*, ***both***, ~~struck~~, ==highlit==,
and `inline code`. A [labelled link](https://example.com), a [[Wiki Page]],
a #project tag, a bare https://example.com/path, and an escaped \*star\*.

Search for `/example.com` from the top. The first match is in the
hidden address, so the link shows its Markdown.

Underscores work too: __bold__ and _italic_. A snake_case_name and
2 * 3 * 4 stay plain.

## Math

Inline formulas like $x^2 + y^2 = r^2$, $\alpha \rightarrow \beta$, and
$\frac{a+b}{c}$ conceal to Unicode symbols. A display block between `$$`
lines has room to stack a fraction. Try `j` and `k` on the drawn rows,
then `i` to see the whole block and `Esc` to draw it again:

$$
\oint \vec{E} \cdot d\vec{A} = \frac{Q}{\varepsilon_0}
$$

## Quotes

> Press `V` here, then `j`. Both lines show their Markdown.
> Press `Esc` and the quote bar comes back.

## Tables

| Key | Does   |
|-----|--------|
| `i` | edit   |
| `v` | select |
| `/` | search |

## Code

```rust
fn main() {
    // a fence that names its language is highlighted
    let greeting: &str = "hello";
    println!("{greeting}, {}", 1 + 1);
}
```

A language shoin does not know keeps the flat slab, and so does
`:set code_syntax off`.

---

Ordinary prose flows in a centered measure with wide margins, and
that's the whole interface.
