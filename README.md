# Aere Agents

Coding agents (Claude Code, Codex, Antigravity, OpenCode, …) that keep working in the background, and one light app for them on Linux, Mac and Windows.

- A background program holds every chat, project and note. Chats go on with no window open.
- The apps only show what it sends and pass on what you say.

It is being written now, in Rust. There is nothing to install yet. Today's Aere Agents is part of [Aere Browser](https://github.com/sskarz/aere-browser).

## What is here

| Folder | What |
|---|---|
| `crates/aere-wire` | What the background program and the apps say to each other |
| `recorded/` | Lines of that language written by today's Swift code, which the tests read and write |
| `tools/record-lines` | How those lines were recorded |
| `docs/rules.md` | How a change gets in |

## Build and test

```sh
cargo test
```

Rust's version is pinned in `rust-toolchain.toml`; rustup installs it by itself.

## Licence

GPL-3.0, see `LICENSE`.
