# markdown 1 (Aere's copy)

This is `markdown` 1.0.0 from crates.io (MIT, from
[wooorm/markdown-rs](https://github.com/wooorm/markdown-rs)) with two faults
mended. Every answer of an agent goes through it, and each of these texts made
it panic, which ends the app (in a browser too, where a panic can't be caught):

- ` - ``` ` with ` 1. ` on the next line: a list item with an open code fence,
  and right after it an item of another list. With two items of the same kind
  it didn't panic, but the second stood inside the first one's list.
  `src/construct/list_item.rs`: the search for an item's end went on over the
  next item where that one begins right where the first ends.
- `a`, `- `, `===`, `b`, `===`, each on its line: an underline that isn't one,
  and right after it a real one. `src/construct/heading_setext.rs`: the first
  is moved into the paragraph after it, which the second then makes a heading,
  at the start that the paragraph had before.

Both are marked in their files. `Cargo.toml` names no benches and only the
test below. The workspace patches this copy in (`[patch.crates-io]` in the root
`Cargo.toml`). It goes again as soon as there is a release with both mended.
gpui-kit catches such panics since 1.1; we are on 0.9.

`cargo test --manifest-path vendor/markdown/Cargo.toml` runs `tests/aere.rs`:
the two faults, and many made-up texts that must not panic.
