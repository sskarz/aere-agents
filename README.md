# Aere Agents

Coding agents (Claude Code, Codex, Antigravity, OpenCode, …) that keep working in the background, and one light app for them on Linux, Mac and Windows.

- A background program holds every chat, project and note. Chats go on with no window open.
- The apps only show what it sends and pass on what you say.

It is being written now, in Rust, on top of [agentloft](https://github.com/agentloft/agentloft). There is nothing to install yet. Today's Aere Agents is part of [Aere Browser](https://github.com/sskarz/aere-browser).

## What is here

| Folder | What |
|---|---|
| `crates/loft-*` | agentloft's background program (`loftd`, `loft-core`), its agents (`loft-harness-*`) and its app (`loft-ui`, `loft-app`) |
| `crates/aere-inbox` | What a project's coordinator hears about its threads, and when |
| `crates/aere-ink` | Hand-drawn lines, frames and the titles' letters, made as small pictures |
| `crates/aere-wire` | What the background program and the apps say to each other |
| `crates/aere-secure` | The secured line between two machines: the greeting, the keys and what is written down about them |
| `crates/aere-notes` | The notes a project's agents and the person share: checked, with Undo, and kept short |
| `crates/aere-artifacts` | Pages, documents, diagrams and pictures that agents make: kept whole, and shown so that they reach nothing |
| `crates/aere-tools` | What agents can call: the names, inputs and words of the tools Aere gives them ([more](docs/agent-tools.md)) |
| `recorded/` | Lines and lists written by today's Swift code, which the tests read and write |
| `tools/record-lines` | How those lines were recorded |
| `docs/rules.md` | How a change gets in |
| `docs/pieces.md` | What is being built, piece by piece |
| `docs/network.md` | What leaves the computer, and what makes it do so |

## Build and test

```sh
cargo test -p 'aere-*'         # ours
cargo test -p loftd            # the background program
cargo build -p loft-app        # the app: needs Zig 0.17, and on Linux the libraries in .github/workflows/ci.yml
```

Rust's version is pinned in `rust-toolchain.toml`; rustup installs it by itself. More in `CONTRIBUTING.md`.

## Licence

GPL-3.0, see `LICENSE`. The parts that came from agentloft are under Apache-2.0, see `LICENSE-APACHE` and `THIRD_PARTY_NOTICES.md`.
