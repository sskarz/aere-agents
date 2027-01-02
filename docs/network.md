# What leaves the computer

Aere Agents has no website, no account, no tunnel and no server of its own, and it tells nobody that it runs. What does leave the computer goes to places the person already works with: the agents they installed, their projects' remotes, GitHub, and what they ask for. This page lists all of it. A change that adds to it adds it here, with what starts it and how to turn it off.

## By itself

Without a press of a button, once there is a reason:

| What | Where to | When | Off |
|---|---|---|---|
| Whether an installed agent has a newer version | `registry.npmjs.org` or `formulae.brew.sh`, wherever that agent was installed from | An app opens or a setting is saved, once in 6 hours at most, or in half an hour if it fails | – |
| Whether a newer Aere Agents is out (the complete signed update feed: app name, date, item count and every item's version, build, enclosure address and size, checked with Ed25519; last signed date and version kept so an older feed is refused; the signed date must be within 30 days) | GitHub: `raw.githubusercontent.com/sskarz/aere-agents/main/appcast.xml` | The engine starts (at login or with the app) if Settings ▸ About & Updates ▸ Automatic Update Checks was on then | Settings ▸ About & Updates: turn Automatic Update Checks off, or `[updates] check_automatically = false` |
| Which models an agent has, and what pays for them ([agents.md](agents.md#what-pays-for-a-chat)) | What that agent's own program asks for | An app opens, or an iPhone or another machine comes in; a chat's agent says that something else pays, once in 5 minutes at most | Settings ▸ Agents: turn the agent off |
| `git fetch` of the branch a thread started from | The project's remote | A thread gets a copy of the project; Settings ▸ Worktrees is opened; and for threads with a copy, to see what was merged: after their pull request is, when the engine starts and every hour | `[worktrees] cleanup = "off"` stops the looks for what was merged |
| `gh api user` (the account's name) | GitHub, as the person's own `gh` is signed in | The window for a new project is opened | Don't install `gh`, or sign it out |
| `gh pr view` | GitHub, as the person's own `gh` is signed in | After a turn of a thread with a branch of its own. While its pull request is open also when the engine starts, then every 20 seconds to 5 minutes | Don't install `gh`, or sign it out |
| `gh api repos/…/pulls/…` | GitHub, as the person's own `gh` is signed in | A chat is on the screen with an answer that names a pull request (its address, “PR 157”, “#157”): once for each, again after 2 minutes while it is open and shown. 60 in 10 minutes at most | Don't install `gh`, or sign it out |
| A picture in an answer, at its address on the web ([below](#pictures-in-answers)) | That address, over HTTPS alone and only on the open internet: no cookies, no sign-in, no word of where the picture stands. Its answer may send on, by the same rules | The answer is on the screen, once; then the picture is kept with the chat, and an address without one isn't asked again while the engine runs. One that didn't answer is asked again when the chat is opened anew. By itself only where asking tells nobody anything new, else when the person presses it | – |
| A chat's title | The agent's maker, through the agent's own program | With a chat's first message: Claude Code names a chat only when asked, as its own apps do. With `[titles] generate = true` (off unless turned on) the agent picked there is asked in its place | Name the chat before the first message, or Settings ▸ Agents: turn the agent off |
| The suggested next message (off unless turned on) | The agent's maker, through the agent's own program | After a turn | `[threads] suggest_next = false` |
| A plan's limits, and of a ChatGPT account what it used by day | The agent's maker, through the agent's own program | Settings ▸ Usage is opened, or what a chat with Codex used; an iPhone is connected, once in 4 minutes at most. After a turn, that chat's agent (of OpenCode only its Go plan, for a chat on it: once in 3 minutes at most, sooner after a reply that failed or a question that wasn't answered, and also as such a chat begins); and the other agents too once it is nearly used up, to see who could go on. An agent is never asked with a message to its model | Settings ▸ Agents: turn the agent off |
| A chat, to the agent that goes on with it (off unless turned on) | That agent's maker, through the agent's own program | The agent before is nearly used up, or a limit stopped it | Settings ▸ Threads ▸ When an agent runs low: Ask me |
| A tool the person added to a project, and the next key for a sign-in to it | The address the person typed, and the service they signed in to there | An agent of the project starts, or uses it. A tool that is a program on this computer sends what it sends | Turn the tool off, or take it out |
| That a sign-in to a tool is over | The service it was made at | The person signs out or takes the tool out (two minutes later: it can be put back until then), or the project is removed | – |
| Whether a server for models that the person added answers | The address they gave, a key of its own only over an encrypted line or on this computer | Settings ▸ Agents is opened, unless it has a key | Remove it there |
| Automations | The agent's maker, through the agent's own program | At the time the person set | Turn the automation off |
| Going on when a plan's limit is over (off unless turned on) | The agent's maker, through the agent's own program | When the limit is reset | `[threads] resume_at_reset = false`, or the chat's own switch |
| Whether the browser Aere Agents set up has a newer version, and that version | Google: `googlechromelabs.github.io`, then `storage.googleapis.com` | Only where the person had one set up: a page opens in it, once a day at most, or an hour later if Google can't be reached | Settings ▸ Browser ▸ Keep it updated, or `[browser] keep_updated = false` |
| Where this computer is, on the same local network (Bonjour: a mark of its key and a port, and its name while the page for it is open) | Everybody on that network, not past it | The page for other machines is open, or a device that comes without SSH was allowed | Turn sharing off there |
| A question where the person's other machines are (Bonjour: marks of their keys) | Everybody on the same local network, not past it | The page for other machines is open, or one that is connected both ways can't be reached while the app shows them | Take them out of the list |
| A line to each machine that is connected both ways | That machine, where it was the last time or says it is now | The app shows them, and a minute longer | Take it out of the list |
| The same to a machine that was added by an address | That machine, through the person's own `ssh` | As above | Take it out of the list |
| `tailscale status` | Tailscale's own program on this computer. It asks no server | A device comes in over Tailscale, once in 30 seconds at most. Every ten seconds while the page for other machines is open | Turn sharing off, close the page |
| A question who is there | The person's own machines on Tailscale that are on now, ports 47370 and 47371 | Every ten seconds while the page for other machines is open | Close the page |
| A window on another computer | That computer, through the person's `ssh` | An app opens, if it was open last time | Close that window |

## When asked

A message to an agent; Check for Updates… in Settings ▸ About & Updates (the signed update feed on GitHub; the disk image is not downloaded); an agent's update and sign-in; an agent's own program, where it isn't installed and the person presses Set up (`registry.npmjs.org` says which version and has the file; Antigravity's version is written in Aere, and `storage.googleapis.com` has its file); a key of the person's own, to the service it is for and no other, to see whether it works (`api.anthropic.com`, `api.openai.com`, `generativelanguage.googleapis.com`, `openrouter.ai`); the key that OpenRouter makes when the person connects it in their browser (`openrouter.ai`); cloning, pushing, pull requests and the list of issues; the models for speech and for cleaning up what was said (`huggingface.co`); a page in the built-in browser; Google's Chrome, where there is no browser and the person presses Set up browser (`googlechromelabs.github.io` says which version, `storage.googleapis.com` has the file); the marketplace of plugins for projects, when the person opens it, once an hour at most (`raw.githubusercontent.com` for Claude Code's, OpenAI's and any the person added; `www.gstatic.com` for Antigravity's; Claude Code's and Codex's own programs say which more they have; the plugins' pictures come from the same two, each once: one that is said to be anywhere else isn't asked for), and a plugin's files when they open its card (`codeload.github.com`, `www.gstatic.com`), both also from Settings ▸ Plugins & Skills, where that page itself reads the marketplace for pictures and newer versions, and from a project's page, which shows the pictures of the plugins that the person's agents have; a plugin of OpenCode's that the person types the name of, and, while that page shows OpenCode's, the newest version of those whose settings name one, once an hour (`registry.npmjs.org`); what an agent's own program fetches when the person adds or updates a plugin there, or signs in to a server; a library that an artifact, or a view drawn by an agent, loads from one of the code sites in `aere-artifacts` and `loft-view`, while the app shows it or its small picture.

## Pictures in answers

An address says something to whoever stands behind it, and an agent can put anything into one, a chat's secrets too. So a picture an agent names loads by itself only when (`crates/loft-core/src/chat_media.rs`):

- it is on a big public host whose owners of pictures don't see who asks (the list is `OPEN` in `chat_media/address.rs`); or
- the agent got a page of that site with its own web tool, and this very address stood in the page; or
- the person let the agent use that site, or typed the address in the message box of a chat of their own, in the window that shows it and since it opened. What they quoted from an answer, took from a proposed message or an earlier one, or what an agent sent in their name doesn't count, and in a project no address does: other agents write there too.

Any other waits for a press, which also shows those of the same host that waited beside it. An address with a key in it, or one that says “delete” or “unsubscribe”, always waits. By themselves at most 8 load from one site (4 from Wikimedia) and 32 from all sites together in a chat. This computer and its own network are never asked, whoever pressed and wherever an answer sends on: the names are looked up first, and the connection goes to the very addresses that were looked at. (Where the system's settings name a proxy, the proxy looks the name up once more.)

Of a video or a sound nothing is loaded before it is played. Pictures are kept with the chat for 90 days, 1 GB of them at most, and go with it.

## Not ours to say

**The agents are programs of their own.** Claude Code, Codex and the others talk to their makers, look for their own updates and send what they send. The same goes for `git`, `gh`, Chrome and Android's tools once they run.

## The page in a browser

The engine can serve the app's window as a web page (`[web] enabled = true`, off by default, `127.0.0.1` unless told otherwise). A browser gets in with a pairing link and nothing else. No other website can show it in a frame. Whoever wants to reach it from elsewhere sets that up themselves: `network = true` (Settings ▸ Web access) for the same local network, `bind`, or a proxy of their own named in `allowed_hosts`.

Settings of agentloft's website and tunnel (`website`, `tunnel`, `cloudflared_cli`, `cloudflare_cert`) in an older `config.toml` do nothing here.

## While OpenRouter is connected

OpenRouter's page sends the person's browser back to an address on this computer. For that the engine listens on `127.0.0.1`, on a port and under a path of 244 random bits made for that one time, from the press of Connect until the answer has come, the person cancels or five minutes are over. Whoever doesn't know the path is told nothing, and what comes there is worth nothing without the word the engine keeps to itself (PKCE).

## The door for the person's other machines

An iPhone or another machine of the person's connects to this computer (`crates/aere-door`). For them it opens one port, 47370 or one of the three after it, on every network this computer is in, only while the page for it is open or once such a device was allowed. The line is encrypted, nobody gets in without the person's yes on this computer, and nothing passes a server of anybody's. Over SSH it needs no port of its own. A terminal ([who may use one](who-may.md#a-terminal-on-this-computer)) goes over that same line, in both directions.

Opening a `localhost` link in a chat of another machine opens a port on this computer's loopback address (43,000 to 43,999) and forwards it over that same line to the other machine's port; nothing new leaves this computer, and the other machine only reaches its own loopback address. An agent on another machine using this computer's browser loads pages in the daemon's browser here, with the sites the person explicitly allows on a card, as any agent's page does.

The person can also connect another machine from here. Then both people see the same six digits, both say yes, and each opens the other one. This computer goes only to a machine that the person picked or allowed. One that it knows has to prove with its key that it is the one before it hears anything of this computer. On a first connection there is no key yet to prove it with: whoever answers at one of that machine's addresses and says that it is the one hears this computer's name and public key first. Then it has to show its own key, and if that isn't the one the person picked it gets no digits and no question, and the next address is tried, eight at most. Turning sharing off keeps others out. It doesn't end the lines that this computer opens to other machines: removing the machine does.

Where that machine is, it says itself or the local network does. Only numbers and Tailscale's own names count, so that nothing else is looked up, and never this computer. Of what is said on a local network only addresses of that same network and Tailscale's count, and only the four ports of Aere's.

While it listens it also says on the local networks, though not over Tailscale, that it is there (Bonjour, `src/notices.rs`): once when that changes, and when somebody asks. Of what others say there it keeps only where the person's other machines are, and while the page is open those that could be connected: 64 at most, for two minutes. Once a minute it looks whether this computer is on another network; that asks nobody.

## How it is tested

`crates/loftd/tests/no_network.rs` starts the real engine and runs a chat with the stand-in agent in a plain folder:

- A trap notes every request that goes by the system's proxy settings, as the engine's own do. Getting an agent from npm, once the person asks for it, trips it, so the trap works.
- On Linux and Mac the programs the engine knows how to start are stand-ins that note how they were called.
- On Linux the engine also runs under a rule that ends it when it opens an internet socket. Getting an agent does end it, so the rule holds.

It covers the start and that chat, not what comes hours later and not a project with a remote. Tests in `loft-core` cover that nothing is fetched with cleaning up turned off.
