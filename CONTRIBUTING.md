<!-- Changed for Aere Agents. -->
# Working on Aere Agents

How a change gets in is in [`docs/rules.md`](docs/rules.md). This file is agentloft's own guide to the code we build on: `loft-*` crates, the app and the build. Its plan and decisions are kept in [`docs/PLAN.md`](docs/PLAN.md) and [`docs/adr/`](docs/adr/README.md); where they and `docs/rules.md` or `docs/pieces.md` differ, those two count.

## Getting started

```sh
cargo xtask dev        # build + run the app against an isolated ./.dev-home
cargo xtask ci         # fmt, clippy, tests, cargo-deny (what CI runs)
cargo xtask live-claude  # end-to-end against the real `claude` CLI (costs tokens)
```

- The toolchain is pinned in `rust-toolchain.toml`.
- `cargo xtask ci` needs `cargo install cargo-hakari cargo-deny`.
- **The web client is built with the app.** `cargo xtask dev`, `bundle` and `install` also build the browser version of the UI into `target/web` (`install` and `bundle` in release), which the daemon serves. It is the same `loft-ui` code built for wasm, so a desktop build without it leaves browsers on an old UI that lacks the latest changes. `--no-web` skips it when you only need the desktop app.
- **Always use an isolated `AERE_AGENTS_HOME`** when running dev builds (`xtask dev` does this). Never point a dev daemon at your real `~/.aere-agents`.

## Keeping builds fast

A build from nothing takes about a minute; after that, a change should cost seconds whatever cargo command you run. Three things keep it so:

- **One build of each dependency.** Cargo picks a dependency's features from the packages a command names, so `-p loft-ui`, `-p loft-app -p loftd` and `--workspace` used to compile GPUI and everything on it once each. Every crate depends on `crates/workspace-hack`, which names those dependencies with all their features ([`.config/hakari.toml`](.config/hakari.toml)). After changing a dependency or its features, run `cargo hakari generate`; CI fails until you do.
- **The tests that open a window are opt-in**: `cargo test -p loft-ui --features test-support` and `cargo test -p loft-terminal --features test-support` (CI and `cargo xtask ci` run them). They need GPUI's test platform, and switching that on for every test run compiled GPUI a second time.
- **libghostty-vt is built once per machine**, not once per checkout and profile ([`vendor/ghostty-vt-sys`](vendor/ghostty-vt-sys/README.md)): a new worktree copies it from `~/Library/Caches/ghostty-vt-sys`.

If a command you expect to be quick recompiles dependencies, something has split the build again: `cargo build --timings` shows what was compiled.

## Architecture rules

- `loft-core`, `loft-store`, `loft-harness*` and `loftd` must not depend on GPUI.
- `loft-ui` / `loft-app` never spawn processes or touch SQLite; everything goes through `aere-agentsd`.
- Agents are driven through structured protocols only — no TUI scraping (ADR-0002).
- New harness behaviour needs fixture coverage (recorded CLI transcripts under `crates/loft-harness-*/fixtures/`).

## Licences

- Crates named `loft-*`, `workspace-hack`, `xtask/`, `packaging/`, `assets/` and the older pages in `docs/` came from agentloft and stay under Apache-2.0 (`LICENSE-APACHE`), our changes to them too: that way its fixes can come here and ours can go there.
- Crates named `aere-*` are ours, under GPL-3.0 (`LICENSE`). An Aere build holds both, so the whole is under GPL-3.0.
- No code from a GPL project in a `loft-*` crate.
- Never `git commit -s`: it would put an email address into a public commit. Commits use a GitHub noreply address.
