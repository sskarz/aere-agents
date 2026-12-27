# What leaves the computer

Aere Agents has no website, no account, no tunnel and no server of its own, and it tells nobody that it runs. What does leave the computer goes to places the person already works with: the agents they installed, their projects' remotes, GitHub, and what they ask for. This page lists all of it. A change that adds to it adds it here, with what starts it and how to turn it off.

## By itself

Without a press of a button, once there is a reason:

| What | Where to | When | Off |
|---|---|---|---|
| Current model prices | `models.dev` | Settings ▸ Usage is open and has turns to price; once a day at most, once an hour if it fails | Settings ▸ Usage ▸ Look up current prices, or `[usage] price_catalog = ""` |
| Whether an installed agent has a newer version | `registry.npmjs.org` or `formulae.brew.sh`, wherever that agent was installed from | An app opens or a setting is saved, once in 6 hours at most, or in half an hour if it fails | – |
| Which models an agent has | What that agent's own program asks for | An app opens, or an iPhone or another machine comes in | Settings ▸ Agents: turn the agent off |
| `git fetch` of the branch a thread started from | The project's remote | A thread gets a copy of the project; Settings ▸ Worktrees is opened; and for threads with a copy, to see what was merged: after their pull request is, when the engine starts and every hour | `[worktrees] cleanup = "off"` stops the looks for what was merged |
| `gh api user` (the account's name) | GitHub, as the person's own `gh` is signed in | The window for a new project is opened | Don't install `gh`, or sign it out |
| `gh pr view` | GitHub, as the person's own `gh` is signed in | After a turn of a thread with a branch of its own. While its pull request is open also when the engine starts, then every 20 seconds to 5 minutes | Don't install `gh`, or sign it out |
| A chat's title | The agent's maker, through the agent's own program | With a chat's first message: Claude Code names a chat only when asked, as its own apps do. With `[titles] generate = true` (off unless turned on) the agent picked there is asked in its place | Name the chat before the first message, or Settings ▸ Agents: turn the agent off |
| The suggested next message (off unless turned on) | The agent's maker, through the agent's own program | After a turn | `[threads] suggest_next = false` |
| A plan's limits | The agent's maker, through the agent's own program | Settings ▸ Usage is open, or the pointer is on the gauge in a chat; an iPhone is connected, once in 4 minutes at most | Settings ▸ Agents: turn the agent off |
| Automations | The agent's maker, through the agent's own program | At the time the person set | Turn the automation off |
| Going on when a plan's limit is over (off unless turned on) | The agent's maker, through the agent's own program | When the limit is reset | `[threads] resume_at_reset = false`, or the chat's own switch |
| Whether the browser Aere Agents set up has a newer version, and that version | Google: `googlechromelabs.github.io`, then `storage.googleapis.com` | Only where the person had one set up: a page opens in it, once a day at most, or an hour later if Google can't be reached | Settings ▸ Browser ▸ Keep it updated, or `[browser] keep_updated = false` |
| Where this computer is, on the same local network (Bonjour: a mark of its key and a port, and its name while the page for it is open) | Everybody on that network, not past it | The page for other machines is open, or a device that comes without SSH was allowed | Turn sharing off there |
| `tailscale status` | Tailscale's own program on this computer. It asks no server | A device comes in over Tailscale, once in 30 seconds at most | Turn sharing off |
| A window on another computer | That computer, through the person's `ssh` | An app opens, if it was open last time | Close that window |

## When asked

A message to an agent; an agent's update and sign-in; cloning, pushing, pull requests and the list of issues; the models for speech and for cleaning up what was said (`huggingface.co`); a page in the built-in browser; Google's Chrome, where there is no browser and the person presses Set up browser (`googlechromelabs.github.io` says which version, `storage.googleapis.com` has the file); a library that a view drawn by an agent loads from one of the code sites in `loft-view`.

## Not ours to say

**The agents are programs of their own.** Claude Code, Codex and the others talk to their makers, look for their own updates and send what they send. The same goes for `git`, `gh`, Chrome and Android's tools once they run.

## The page in a browser

The engine can serve the app's window as a web page (`[web] enabled = true`, off by default, `127.0.0.1` unless told otherwise). A browser gets in with a pairing link and nothing else. No other website can show it in a frame. Whoever wants to reach it from elsewhere sets that up themselves: `network = true` (Settings ▸ Web access) for the same local network, `bind`, or a proxy of their own named in `allowed_hosts`.

Settings of agentloft's website and tunnel (`website`, `tunnel`, `cloudflared_cli`, `cloudflare_cert`) in an older `config.toml` do nothing here.

## The door for the person's other machines

An iPhone or another machine of the person's connects to this computer, never the other way round (`crates/aere-door`). It opens one port, 47370 or one of the three after it, on every network this computer is in, only while the page for it is open or once such a device was allowed. The line is encrypted, nobody gets in without the person's yes on this computer, and nothing passes a server of anybody's. Over SSH it needs no port of its own.

While it listens it also says on the local networks, though not over Tailscale, that it is there (Bonjour, `src/notices.rs`): once when that changes, and when somebody asks. It keeps nothing of what others say there. Once a minute it looks whether this computer is on another network; that asks nobody.

## How it is tested

`crates/loftd/tests/no_network.rs` starts the real engine and runs a chat with the stand-in agent in a plain folder:

- A trap notes every request that goes by the system's proxy settings, as the engine's own do. Asking for prices is the one thing that trips it.
- On Linux and Mac the programs the engine knows how to start are stand-ins that note how they were called.
- On Linux the engine also runs under a rule that ends it when it opens an internet socket. Asking for prices does end it, so the rule holds.

It covers the start and that chat, not what comes hours later and not a project with a remote. Tests in `loft-core` cover when prices are fetched and that nothing is fetched with cleaning up turned off.
