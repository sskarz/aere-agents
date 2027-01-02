# The pieces

What is being built, one thread for each. The goal: Aere's agents, projects and notes as a program of their own on Linux, Windows and Mac, with a GPUI app, on top of agentloft. The Mac browser and the iPhone app stay in Swift and later become clients of it.

**Start** from `main`, in a branch of your own, and read [`rules.md`](rules.md). Say in your first pull request which piece it is. Is something here wrong or missing? Change this page in the same pull request.

"Spec" names files in [aere-browser](https://github.com/sskarz/aere-browser) at `af7cb63`. They say how things behave today, down to the numbers. Carry over the rules and their tests, not the Swift.

## Can start now: new crates that need nothing from the engine

Each is a library with plain types: no window, no socket, no clock of its own (the time is handed in), no async unless it says so. That is what makes every rule testable. Only `Cargo.lock` is shared; when it conflicts, take main's and run `cargo check`.

### 1. The secure line: `crates/aere-secure`

How a phone or another machine is known, and the encrypted line to it.

- **Spec:** `Aere AgentKit/Remote/RemoteHandshake`, `RemoteSecureLine`, `RemoteKeyStore`, `RemoteDirect`, `RemoteDirectLine`, `RemoteSetup`; `Aere Browser/Agents/Remote/Direct/RemotePairing`; `docs/features/your-machines.md`; `RemoteSecureLineUnitTests`.
- **Does:** the greeting (`aere-wire` has its messages), six digits both sides show, the line's two channels, the links in `recorded/links.jsonl`, keys kept in a file only the person can read (its folder too, on Windows by its access list), counting tries against guessing. Also who may come in (`Gate`): the list of allowed devices, the question to the person as it stands, and connecting two machines both ways.
- **Not:** opening ports, finding machines, asking the person. It takes bytes and gives bytes.
- **Use** RustCrypto or `ring` for every primitive. None of our own. Keys are wiped from memory and have no `Debug`.
- **Done when** lines and signatures made by the Swift code open here and the other way round (record them with `tools/record-lines`), and a wrong key, a changed byte, a repeated, dropped or moved frame, someone in between and an endless frame are each refused in a test.
- **Reviews:** security by two reviewers who don't see each other's findings.

### 2. The coordinator's inbox: `crates/aere-inbox`

What a coordinator hears about its threads, and when.

- **Spec:** `docs/features/coordinator-inbox.md`, `project-lead.md`, `project-to-project.md`; `Agents/Projects/ProjectInbox`, `ProjectCoordinator`, `ProjectAnswers`, `ProjectForwards`, `AwaySummary`; `AgentPaneE2ETests+CoordinatorInbox`, `AwaySummaryUnitTests`.
- **Does:** one state per project. In go events (a thread started, reported, ended, failed, asks; the person wrote, left, came back; the coordinator is free or busy; it is now this time). Out come things to do (send this note, show or close this card, notify, wake me at this time). Batching, holding while others work, the limit without the person, the fence around threads' words, work left in the background, the line after being away, saving and reading back. A report the coordinator read by itself needs no note any more.
- **Two rules today's Aere gets wrong. Get them right here, with tests:**
  1. A typed answer closes the question it answers. Pressing the old card afterwards sends nothing. When several questions wait, a typed message answers the one it was written under, or the only one; otherwise it is an ordinary message and every question stays.
  2. A coordinator may give a thread more separation than the project asks for, never less. A project whose threads each work in their own copy isn't overruled by a coordinator that asks for the project's folder. Only the person can.
- **Done when** every rule in the spec has a test, and a run of random events (seeded, the seed printed) never loses a note, never sends one twice, also with a restart at any point.

### 3. A project's notes: `crates/aere-notes`

The memory that a project's agents and the person share.

- **Spec:** `docs/features/project-memory.md`, `earlier-chat-and-memory.md`; `Agents/Projects/Memory/ProjectMemoryStore`, `ProjectMemoryTool`, `ProjectMemoryTidyStore`; `ProjectMemoryUnitTests`, `ProjectMemoryTidyUnitTests`.
- **Does:** plain Markdown files the person may edit at any time, in the same folder layout as today; view, create, replace, delete with the same limits and refusals; who saved what; history and undo; the person's rules, which no agent can change; the tidy's copy, lock and swap. It doesn't run an agent.
- **Watch:** names from agents (no way out of the folder: links, `..`, drive letters, `CON`, streams with `:`, names that differ only in case), two programs writing at once, a kill in the middle of a write.
- **Done when** the rules table has a test per line, a folder written by today's Aere is read and written back unchanged, and a program killed at any step of a save leaves the old note or the new one.

### 4. Artifacts: `crates/aere-artifacts`

Pages, documents, diagrams and pictures that agents make.

- **Spec:** `docs/features/artifacts.md`; `Agents/Artifacts/AereArtifacts`, `ArtifactFiles`, `ArtifactComments`, `ArtifactRender`, `ArtifactSchemeHandler`, `ArtifactExport`; the five `Artifact…UnitTests`; `ArtifactSandboxE2ETests`.
- **Does:** kinds, versions, ids that are never used again, limits, whole-or-absent writes, comments and which of them are sent to the agent; the HTML Aere writes for documents, diagrams and pictures; which answer (type, headers, content rules) a page's request gets, so that a page reaches no network, no disk and no other artifact.
- **Store:** `rusqlite`, the version agentloft uses (`Cargo.toml`), in a file of its own.
- **Not:** the window that shows a page. Give the content rules as text and a function from request to answer.
- **Done when** a file swapped between check and read, a link out of the folder, a huge or endless input and a page that tries each way out are refused in tests, and a kill at any step leaves every version whole.

### 5. What agents can call: `crates/aere-tools`

The names, inputs and words of the tools Aere gives an agent.

- **Spec:** `Agents/Projects/ProjectMCPTools` (+ `OtherProjects`), `ProjectSkill`, `Agents/Artifacts/ArtifactMCPTools`, `ArtifactSkill`, `Agents/Projects/Memory/ProjectMemoryTool`, `Agents/Pane/Earlier/EarlierChatTool`; `docs/features/context-budget.md`; the recorded lists in `tools/context-budget/fixtures`; `ArtifactToolsUnitTests`, `ContextBudgetUnitTests`.
- **Does:** the list for a coordinator, a thread and a chat outside projects; a call read into a typed Rust value with every limit checked, or a refusal in words an agent can act on; the words of each answer; the skill's text. Not the browser tools (agentloft has its own).
- **Not:** doing what was asked. That is the engine's.
- **Look at** `crates/loftd/src/mcp.rs` for agentloft's own tools (`spawn_thread`, `wait_for_threads` and more). Which of the two stays where one does the same as ours, and why: [`agent-tools.md`](agent-tools.md).
- **Done when** the lists are the same bytes as the recorded ones, the same bytes on every run, within the token limits, and a random or hostile input never gets further than a refusal.

## Start when the base is on main ([pull request 1](https://github.com/sskarz/aere-agents/pull/1))

### First, because nobody may use it before

The findings themselves are in the project's files, not here.

### 6. Approvals hold on every harness: `crates/loft-harness-acp`, `loft-harness-claude`, `loft-harness-codex`

**Done when** tests with a stand-in agent show, on every harness, that whatever needs the person's yes waits for it.

### 7. Who may control the engine: `crates/loft-client`, `loftd/src/conn.rs`, `loftd/src/mcp.rs`, `loft-core/src/agent_limits.rs`

Each agent's connection has a key of its own for its session (handed over without showing in arguments, logs or saved files), with a role that reaches its own thread and what its project allows. The app proves itself with a key only the person can read. Every request the daemon knows is listed with who may make it, and a new one is refused until it is listed. **Done when** a test goes through all requests for each role, and an agent can neither answer its own approval, change settings, nor read another project. Say plainly in the docs what this can't stop: a program that runs as the person, outside any sandbox, can read the person's files.

**Done.** Every request, who may make it, and what this can't stop: [`who-may.md`](who-may.md).

### 8. No website, no tunnel, no calls home: `cloud/`, `loftd/src/web/`, `loft-config`, `loft-web`

Take out the author's website, the account, the tunnel and everything that contacts them; the look for agentloft's newest release (`loft-core/src/lib.rs`, `check_app_update`); the prices fetched at start from models.dev only when they are shown, and not at all when the person turned them off. Keep what serves a browser on this machine, off by default. **Done when** a test starts the engine, runs a chat with the stand-in agent and shows that nothing tried to reach the network.

**Done.** What the engine can still reach, and what makes it do so: [`network.md`](network.md).

### 9. The browser tools ask first: `loft-core/src/browser.rs`, `thread.rs`, `crates/loft-browser`

They come under the same approvals as other steps, with a profile for each project. **Done when** a page or an agent can't act on a site the person didn't allow, in tests.

### 10. The smaller security findings

One pull request each, from the list in the project's files. And read what nobody has yet: `unsafe` in `loft-sim`, the video code, the document readers in `loft-docs`, `loft-store`.

### Then the engine

### 11. Agents as Aere treats them: `crates/loft-harness*`, `loft-core/src/thread.rs`

Aere never changes how an agent behaves. Off by default: compacting while idle, suggesting what comes next, a standing note to Codex (but for one line about the person's other machines, with their yes), `--allow-dangerously-skip-permissions` for Claude Code. Modes, models and commands are read from the agent, never written into the code. Add Copilot. An agent that has nothing to do is ended after a while and comes back with the next message (today: 10 minutes; not while something runs in the background).

[`agents.md`](agents.md) says what Aere does and doesn't do to an agent. Two pull requests: the first has everything but the modes; the second reads the modes from the agent, so that a thread keeps the agent's own mode instead of one from a fixed list.

### 12. The coordinator, notes, artifacts and tools in the engine: `crates/loft-core`, `crates/loftd`

After 2 to 5 and 7. A project has a coordinator that stays, is woken by its threads and works with no window open. Puts `aere-inbox`, `aere-notes`, `aere-artifacts` and `aere-tools` in. Several pull requests, one for each. **Done when** a stand-in coordinator starts three threads, hears from each and answers, nobody connected, and a restart at any point loses nothing and repeats nothing.

### 13. The door for the iPhone and other machines: `crates/aere-door`

After 1 and 7. Speaks today's language (`aere-wire`) over the secure line and over SSH, and turns it into the engine's own requests. It has the sockets and the clock for `aere-secure`, whose first page says what whoever uses it has to do, and finds the other machines (Bonjour, Tailscale). A phone may do what `aere-wire` lets it. **Done when** the recorded lines of today's iPhone app are answered as the Mac answers them, and a device nobody allowed gets nothing.

### 13a. Switching a chat to another agent: `loft-core/src/limits.rs`, `thread.rs`, `loft-ui/src/items.rs`

After 11. It just goes on (picked by Sanskar on 2026-12-26): no window that asks and no long message in the chat.

- **Does:** picking another agent hands over at once. The chat stays one chat in the list and gets one short line, the old agent's logo, a pen stroke, the new one's and "Codex picks up"; pressing it shows what the new agent was told. If the old agent was cut off (a limit, an error, a stop), the new one carries on at once; otherwise nothing is sent before the person's next message, and switching back before that takes the line away. The menu says that the picked agent reads this chat, and who makes it. If the old chat can't be read, the line says so.
- **Near a limit:** the chat offers the agent with the most left. A setting lets the person have it go on by itself, to the one with the most left or to one they name; asking stays the default.
- **Holds:** the new agent never has a freer mode, yeses given to the old one don't pass over, an open question isn't answered by it, only the person's setting starts it, and it stops and says so when every agent is near its limit.
- **Done when** each of these has a test, and the hand-over looks the same by hand and by itself.

### Then the app and the way to people

### 14. Our name: the whole workspace

Agentloft becomes Aere Agents wherever a person or the system sees it: program names, folders, socket, app ids, icons, texts. The crates keep their names, so that agentloft's fixes can still be merged. The app's "Apache-2.0" (`xtask`, `loft-ui/src/workspace.rs`) becomes the whole's GPL-3.0. Small, touches much, so it goes in alone and quickly.

**Built (2027-01-01).** `packaging/app.conf` names it "Aere Agents" (`dev.sanskar.aere-agents`, binaries `aere-agents`/`aere-agentsd`, data `.aere-agents`, Aere's Cue icons); `[workspace.package]` is `0.0.1`; the data home is `~/.aere-agents` (`~/.aere-agents-dev` for dev), the socket `aere-agentsd.sock` (`\\.\pipe\aere-agentsd-<hash>` on Windows), project config `.aere-agents/config.toml`, branch prefix `aere`; menus, About, notifications, web page, errors and agent messages say Aere Agents or `aere-agentsd`, and the app license reads GPL-3.0. `AERE_AGENTS_*` env vars replace `AGENTLOFT_*` with the old spellings still read. Crate names, the MCP server name `agentloft` and the view JS API `agentloft` stay; `tests` updated.

### 15. The look: `crates/loft-ui`

Aere's ink look, light and dark, motion, few words. **Spec:** `docs/features/logo-and-design-system.md`, `smooth-transitions.md`, `less-text`; `Aere Browser/Design`; `phone/Shared/Ink.swift`. Mockups are Sanskar's to pick before it is built.

Since the first part went in, picked by Sanskar on 2026-12-26, for the Mac browser's pane and for this app alike:

- **Cue moves** (the "Playful" version): he answers a tap, a drag and what the app does. In: `crates/aere-cue` (how he moves and looks), `crates/loft-ui/src/cue.rs` (where he is shown). Nothing moves at rest, loops go with the spinners' clock, and with less motion set in the system a pose only fades. He leans the same way towards "Allow" and "Deny". **Spec:** `docs/features/cue-mascot.md` and the shared `CuePlay.swift` in aere-browser.
- **What an agent does is one line** that changes, instead of a list that grows (picked 2026-12-27): "Searching the web for “ink trails” 16s". A press opens the steps above it; what the agent says folds those before it. In: `crates/aere-steps` (the words of a step and the rules of the line), `NowLine` and `push_live_rows` in `crates/loft-ui/src/store.rs`, `render_now_line` in `items.rs`. **Spec:** `docs/features/agent-step-line.md` in aere-browser. What differs: helpers have their cards in the chat, so the line names one only while nothing else runs. Between two steps it says "Working". While the chat waits for the person there is no line, the card that asks is there. A step that was stopped or refused isn't said on the line, it is counted where its steps are folded. The window's width says whether there is little room.
- **A long, busy chat opens and switches at once.** In the Mac browser every row of a chat was built anew each time one came back to it. Measured there on 2026-12-27: with 390 rows the app stood still for 1.0 s on the way to the chat and 0.65 s on the way out, with a short chat for less than 0.1 s. What cost the time: a view for every row, made on coming and thrown away on leaving; all of them restyled just before they were dropped; laying them out and freeing them. Reading Markdown and measuring text cost little. Here only the rows on the screen are drawn (GPUI's `ListState`), and an answer's Markdown is read when its row shows, then kept. Every change to the chat, in a project's page, a coordinator's chat and the side panel too, keeps these: build only what is on the screen; coming back to a chat builds nothing that is still there, and finds the place where one was; leaving a chat does nothing that grows with its length, and nothing to what is about to go; what an agent writes touches its own row alone, and nothing that isn't on the screen. **Done when** a test opens, leaves and comes back to a chat of 5,000 rows with an agent writing in it, and fails if the number of rows built grows with the length of the chat. A count, not a time: a time would be unsteady.

### 16. Projects in the app: `crates/loft-ui`

After 12, on 15. The project's page with its coordinator and threads, the question cards, notes, artifacts with versions and comments.

The Context tab shows tools and skills as pictures (picked 2026-12-26): the instructions on top, then a grid of icons with the marketplace as the last tile, then folders and notes in one list by name and last change. Pressing the instructions opens the project's settings. An icon gets a white tile, because many are black and vanish on a dark one; an entry without one shows its first letter. **Spec:** the Context tab and `ProjectPluginCatalog` in aere-browser, once they have it. The project's page keeps to piece 15's rules for long chats.

A project's settings hold who coordinates and who works in its threads, each as an agent and its model *together*: one pick, and every new thread starts with exactly that, whoever starts it. The coordinator names another agent only when the person asks for it, and a picked one that is gone is never replaced unasked. (The Mac app kept a model for each agent, so a pick under another agent changed nothing; [its pull request 446](https://github.com/sskarz/aere-browser/pull/446).)

While an agent asks something, a message written in the message box *is* the answer, as if typed under "something else": the question closes and no second message goes out. The box says so ("Answer Claude Code…"). The app and the door say which question the person had before them as they wrote (`answers` of `Enqueue`; never for what a button says for them, such as Review), and the engine takes the message for the answer if that question still waits and is the one thing open in the chat, and offers choices beside an answer of one's own (Codex may ask without choices). Files go along as a message beside it. Approvals, secrets, fields of a form and commands (`/compact`) stay what they are, and so do "into the running turn now" and a message that names another chat, which gives the right to read it. The question has to have been up for two seconds, on a phone also its connection: what was sent sooner was about something else. If the question is over by then, it is a message like any other. With several questions, or an answer begun on the card, the app and the door put the words into the question that is shown, and the agent gets all of it together at the end; if the question goes away before, the app puts them back into the message box, while a phone's are gone with the form. Files have no place in a form of the door: with them it is a message. A coordinator's chat shows its threads' questions too: while one of those waits, a message there answers nothing.

### 17. First start and settings: `crates/loft-ui`

On 15. Setting up agents, signing in, connecting a phone or another machine. Few choices, few words. A yes to a new machine turns sharing on again, so the page names those that come in with it before Connect and Allow are pressed (`DoorStatus::let_in_by_a_yes`).

**In:** the first start (`first_start.rs`), setting up and signing in to an agent (`agent_setup.rs`; the engine's part is `crates/loft-core/src/agent_setup.rs` and `sign_in.rs`, on `crates/aere-programs`), and Settings ▸ Your machines (`settings/machines.rs`). Another computer that is connected may open this one, and this one it; its projects and chats stand in the sidebar (piece 24).

### 19. What a chat used: `crates/aere-wire`, `loft-core/src/usage.rs`, `loft-ui/src/settings/usage.rs`

On 17. Only what an agent reports itself is shown, never an estimate, and what it doesn't report is left out. So the costs and savings that agentloft works out from models.dev's prices go, with the prices (`loft-config/src/pricing.rs`, `loftd/src/prices.rs`) and their connection in [network.md](network.md).

The usage card then says what the Mac app's and the iPhone app's say (**Spec:** `RemoteUsage.swift` in aere-browser, once [its pull request 439](https://github.com/sskarz/aere-browser/pull/439) is merged): the last reply and the whole chat, each with its total, what was read from and written to the cache, new input, answer, thinking and models; what was spent; the account's days. All fields are optional, in `aere-wire` too. Where they come from:

- Claude Code: `usage_update.cumulativeUsage` of its adapter after 0.119.2, the whole chat with its subagents, by model. (Here Claude Code runs without that adapter: look for the same in what it says itself.) The adapter's `session.tokenUsage` stays off, it takes the usage out of the prompt's answer.
- Codex: what `thread/tokenUsage/updated`'s total gained in the turn; `account/usage/read` for the account's days, with a ChatGPT sign-in only. Its price for a chat is an estimate of its own, and left out.
- OpenCode and Antigravity: the usage in the prompt's answer.

**Done when** each agent's recorded lines give these numbers, one that reports nothing shows nothing, and the engine asks nobody for prices.

**Built.** Each agent's own counts: `loft-harness/src/counts.rs` and its harness. The card: `loft-ui/src/usage_card.rs`. For phones: `wire_use` in `aere-door/src/agents.rs`. The same fields as pull request 439, which is merged.

### 20. Open chats take an agent's new version: `loft-core/src/agent_versions.rs`, `thread/new_version.rs`

Asked for on 2026-12-27, for every agent: nobody should have to restart one after an update. As aere-browser does it since [its pull request 444](https://github.com/sskarz/aere-browser/pull/444).

**In:** a chat keeps which program its agent was started from. After an update here, 8 seconds after each time a chat's agent has nothing left to do (30 after work of its own in the background, which it may still have something to say about), and with a message that comes later than that, it is looked at again; so an agent that updated itself, or was updated in a terminal, is seen too. The new version is first started by itself, without a conversation and with nobody signed in. Then each chat ends its agent as one that has had nothing to do for long, and the next message starts the new version, in the same conversation, with the model, mode and effort the chat has ([agents.md](agents.md) says what counts as something to do). One that doesn't start takes no chat along, is tried again after 10 minutes, and Settings ▸ Agents says why. Nothing moves while an update runs. **Not seen:** launchers that stay the same (Volta, asdf); and something a command left running that the agent doesn't know of either (`npm run dev &`), which ends with the agent as it does after 10 minutes without work. Trying a new version signs nobody in, but whether a Mac asks about its keychain then has to be looked at there.

### 21. What pays for a chat

Asked for on 2026-12-27, for every agent: whether a chat runs on a plan or on an API key has to be plain. Built for the Mac and iPhone first; the look is the one picked there ("on the model").

**In:** a small tag on the model in the message box, and the model list in groups by whom the models come from, each heading with its tag and where a key comes from (the agent's own sign-in, or the name of a variable). It is only what the agent itself says or what decides it for sure (OpenCode: the provider in the model's name, and the first of its connections). Not known means no tag. `aere-wire` gets an optional `pay` on each model choice, once the Mac's is merged. Beside pieces 17 and 19.

**Rules:** no part of a key is ever read into the app, shown or logged. No prices.

**Done when** each agent's recorded answers give the right tag for a plan, a key and neither, and a chat that moves to another model or agent shows the new one's.

**Built.** How each agent is read is in [agents.md](agents.md#what-pays-for-a-chat). What pays: `loft-protocol/src/pay.rs`, and `pay.rs` in each harness; for each chat, `loft-core/src/who_pays.rs`; the tag and the headings, `loft-ui/src/pay.rs`; for phones, `ModelPay` in `aere-wire`, as [pull request 449](https://github.com/sskarz/aere-browser/pull/449) of aere-browser has it. Not tried: real accounts, Antigravity.

**Since then:** how much of OpenCode's Go plan is used, as [pull request 474](https://github.com/sskarz/aere-browser/pull/474) of aere-browser has it: in the usage card, in Settings ▸ Usage, on the iPhone and for the hand-over near a limit. How it is asked: [agents.md](agents.md#opencodes-go-plan). For whoever wants it elsewhere: `Request::PlanLimits` of `opencode`, read with `aere_limits::opencode::go_plan`. Not tried: a real Go plan.

### 18. Installers and updates: `packaging/`, `xtask`

Signed updates, and packages for Linux, Windows and Mac made as test files by GitHub's machines, each with `LICENSE`, `LICENSE-APACHE` and `THIRD_PARTY_NOTICES.md` inside. A package that is taken off again also deletes `private/chrome` of the home folder, the browser the app may have set up (about 400 MB), and `agents`, the agents' programs it may have downloaded (250 to 420 MB each). Publishing anything needs Sanskar's yes, each time.

**Built (2027-01-01).** `packaging/app.conf` is the one place for name, bundle id, binary names, data folder, homepage and icon paths; version stays in `Cargo.toml`. `cargo xtask dist-mac` builds the Release `.app` + `Resources/web`, preserves `.dSYM` bundles (checked against binary UUIDs), signs inside-out with Developer ID + hardened runtime + `packaging/macos/entitlements.plist` (`com.apple.security.device.audio-input`), ad-hoc signs cleanly when no identity is set, builds a UDZO `.dmg` with `Applications` link + `SHA256SUMS.txt`, and optionally runs `xcrun notarytool` + `xcrun stapler`. `packaging/linux/package.sh` builds the portable tarball, `.deb` and AppImage; `packaging/windows/package.ps1` + `app.iss` build the portable zip and per-user Inno Setup 6.7.4 installer; both have `--dry-run`/`-DryRun` validation. `packaging/update-feed/make_appcast.py` writes a Sparkle-compatible signed feed offline with RFC 8032 Ed25519 and an offline schema test; the feed carries `<aere:generated>` and a channel `<aere:signature>` over the whole inventory (the app asks for it only when Check for Updates is pressed, or at the engine's start while Automatic Update Checks is on, verifies the complete signed feed, requires its date within 30 days and keeps the last signed date/version against replay). `[profile.release]` has `debug = "line-tables-only"` so macOS Cargo's default `split-debuginfo = "packed"` yields `.dSYM` bundles (Windows gets `.pdb`; `web-release` still has `debug = false`), without touching `workspace-hack`. Linux portable and Windows uninstalls remove `private/chrome` and `agents` caches. **Not yet:** GitHub release workflow (`.github` not changed here), installing an update in the app, macOS drag-out cleanup hook, publishing (needs Sanskar's yes). App-side checking reads the feed only when Check for Updates is pressed, or at the engine's start while Automatic Update Checks is on (off by default), verifies the complete feed's `<aere:signature>`, its 30-day freshness and the last seen date/version against replay, using the embedded public key.

## The same as today's Aere Agents

The app has to look and work as the agents part of today's Mac app does, one to one, before anyone compares the two by hand. [`parity.md`](parity.md) has every row: what today's app does, what this one does, and whether it blocks that comparison. These pieces take the rows that do. Each goes by today's code and pages in aere-browser, **down to words, sizes, order, colours, movement and keys**, keeps what `rules.md` says about being light, and changes its rows in `parity.md` in the same pull request. What agentloft has and today's app doesn't stays unless it stands in the way of a row.

**Whose files are whose:** a piece makes new files for what is new. In `workspace.rs`, `items.rs`, `store.rs` and `keymap.rs`, which many need, it changes only its own functions and moves nothing around. Anything else that belongs to another piece: ask its thread.

### 22. A project is a name

- **Rows:** new project with only a name, folders optional and several, no git needed; the twelve stamps in six inks, or a picture; archived projects; a chat in any folder, with recent ones, search, "Own copy" or "Your files".
- **Its files:** `Project` in `loft-protocol` and `loft-store` (with the way over from projects that are a folder), making projects in `loft-core`, `ui/folder_picker.rs`, `ui/project_icon.rs`, `ui/new_in.rs`, `ui/branch_picker.rs`, new `ui/project/sheet.rs`.
- **Beware:** whatever takes `root_path` for granted: worktrees, checks, actions, the terminal, files, project settings, what agents may read. A project without a folder works in a folder of its own that Aere makes. The iPhone's "new project" (`aere-door`) becomes the same thing.
- **Done**, reviewed, Linux only. A project's further folders reach its agents through `further_folders` (`named_projects.rs`). The Context tab and the project's settings show and change that one list; there is no second one beside it.
- **Left:** a thread with several folders has no view of its changes, no merge, no pull request and no way back to before a turn in the app.

### 23. The sidebar

- **Rows:** ⌘N is a chat outside projects; the projects' list with stamp, name, red count and its menu; the chats' list, the last used first and all of them; a chat's menu; ⌘W closes a chat without deleting it; Cue on a row at work, needing you, done, with what hovering shows; unread marks that outlive a restart; the app's keys as today's, and no key given twice.
- **Its files:** `ui/workspace/sidebar.rs`, `ui/keymap.rs`, `ui/settings/shortcuts.rs`, `ui/cue.rs`, unread marks in `ui/store.rs` and `loft-store`.

### 24. Other machines in the sidebar

- **Rows:** each connected machine with its heading, projects and chats, fold, "Show 12 more", "asleep"; a new project or chat on one of them ("Where").
- **Its files:** `aere-door` (`reach/`), `loftd/src/door.rs`, `loft-core/src/machines*`, new `ui/workspace/machines.rs`. The rows themselves look as piece 23 draws them.
- **Reviews:** security, since another machine's words and rights come in here.

### 25. A project's page

- **Rows:** the header with stamp, name, its menu, renaming by double-click and "Needs you · n"; the panel beside the coordinator with Threads and Context; artifacts as a shelf on top of Threads; the New thread card; a thread that opens in the panel, with "Reply in thread…", ⤢ and ‹; the groups' names; filters; a thread's row; words where there is no thread yet; ⌥⌘F.
- **Its files:** `ui/project/mod.rs`, `ui/project/threads.rs`, `ui/panel/mod.rs`, new `ui/project/thread_panel.rs` and `ui/project/search.rs`. The Context tab itself is piece 16's.

### 26. A new chat, and a chat's header

- **Rows:** Recent under the box; the four chips for agent, model, permissions and thinking, shorter where it is narrow; the permissions' names and lines; the header with its underlined name, usage ring, history, to the side, + and ×; renaming there by double-click.
- **Its files:** `ui/model_picker.rs`, `ui/agent_choice.rs`, `ui/usage_card.rs`, the hero and the header out of `ui/workspace.rs` into new `ui/workspace/header.rs` and `ui/workspace/new_chat.rs`. The history's list is piece 29's: here is only the button. What pays is piece 21's.

### 27. The message box

- **Rows:** + with Files, Images and Screenshot; lists that go on by themselves; each agent's own "/" commands; each agent's own keys for queueing, steering, stopping and taking a message back.
- **Its files:** `ui/workspace/compose.rs`, `ui/completion.rs`, `ui/recall.rs`, `ui/attachments.rs`, `ui/browser_paste.rs`, new `crates/aere-box` for the rules of lists and keys, without a window and tested by themselves.

### 28. What a chat shows and asks

- **Rows:** the words while it works; questions as sheets in place of the box, where a number only marks; the permission card, which no key allows; "Always allow in this project", with a list to take it back; threads and pull requests named in an answer as marks with their state; pictures from the web, video and audio in answers.
- **Its files:** `ui/items.rs`, `ui/ask.rs`, `ui/project/cards.rs`, `ui/file_links.rs`, `ui/pictures.rs`, `ui/video.rs`, `loft-core/src/sites.rs`.
- **Beware:** keep what `ui/just_came.rs` and "a message is the answer" do. Pictures from the web come last and by today's rules (`chat-media.md`), not looser: until then none is loaded.
- **Reviews:** security.

### 29. An agent's earlier chats

- **Rows:** the history clock: the agent's own earlier chats, also those from its terminal, by folder, searched, opened and gone on with; `/resume`.
- **Its files:** new `loft-core/src/earlier_chats.rs`, listing and loading in each `loft-harness-*`, new `ui/earlier_chats.rs`. The files an agent keeps are read, never changed: a deleted chat is one the agent is asked to delete.

### 30. Taking back, and being told

- **Rows:** a chat or thread deleted at once with Undo for eight seconds, a question only where something would be lost; Delete Project… with its exact numbers, keeping the copies, Undo; Start a New Coordinator Chat; notifications on Linux and Windows too, which open their chat and go when it is answered.
- **Its files:** deleting in `loft-core` and `loft-store`, `confirm_delete` out of `ui/workspace.rs` into new `ui/workspace/deleting.rs`, `ui/attention.rs`.
- **Beware:** what is deleted for good after the Undo, and by a daemon that stopped in between; the agents' own copies of a chat.

### 31. Agents and projects in Settings

- **Rows:** one plain page for all agents with status, plan, Sign out and Check Again; Antigravity set up and signed in by the app; the person's own keys, each checked; "New chats start in" for all; a project's settings card with General, Memory, Tools and skills, Folders, Allowed.
- **Its files:** `ui/settings/agents.rs`, `ui/settings/projects.rs`, `ui/agent_setup.rs`, `loft-core/src/agent_setup.rs`, `loft-core/src/sign_in.rs`, `crates/aere-programs`, new `loft-core/src/keys.rs`.
- **Reviews:** security: a key is kept like the secrets that exist, and is in no log, argument or answer.

**In:** Settings ▸ Agents as one page (`settings/agents.rs`), with the person's own keys (`loft-core/src/keys.rs`, each tried where it belongs before it is kept), signing in to Antigravity and OpenCode, and "New chats start in". A project's settings are a card over the window (`settings/project_card.rs`): General, Memory (`project_memory.rs`, over `project/notebook.rs`), Tools and skills, Folders, Allowed. It is the same card over a window on another computer. New in the engine for it: muting a project (`MuteProject`), and forgetting all it remembers (`ForgetNotes`). A project has one kind of folder, those it works in (the second list that an earlier build kept in `kit.json` is dropped without a word, on purpose: nobody outside had that build): the Folders page and the Context tab show, add, locate and remove the same ones (`ui/project/folders.rs`, `ui/store/work_folders.rs`). How threads work in a folder is what is picked beside it: one that is added starts with a copy for each thread if it is a git folder, and Settings ▸ Worktrees says only what the folder of a project that is opened by its path starts with. Two windows that change the folders at once don't write over each other (`EditProject`'s `over`). A project that was put away can be read there, and its Archive row brings it back. **Not in:** tidying notes and their earlier sets, which the engine doesn't do yet.

### 32. A project's own tools

- **Rows:** a project's tools (server, keys, sign-in, "Try"); the marketplace.
- After the Context tab, by the same thread.
- The tools are there: `crates/aere-servers` talks to one, `aere-kit` keeps them, `loft-core/src/project_servers.rs` gives them to the agents (`docs/who-may.md` says how), `loft-ui/src/project/tools.rs` shows them.
- The marketplace is there: `crates/aere-market` reads the agents' lists, a plugin's files and what they would run; `aere-kit` (`plugins.rs`, `contents.rs`) keeps a project's plugins; `loft-core/src/project_market.rs` connects them; `loft-ui/src/project/market.rs`, `plugin_card.rs` and `plugins.rs` show them. What a plugin's card says of what it runs is read from its files, and a plugin with something in it that Aere can't read or show is refused. On Linux downloads trust only the certificates that come with Aere, so they fail behind a company's proxy that signs anew.
- Today's app keeps the keys in the Mac's keychain. Here they are in files that only the person's account can read (`private/kits`), on every system. Whether the installed app on a Mac uses the keychain is decided with piece 18, which signs it.
- Differs from today's app: a tool that is turned off or taken out ends at once for the agents that have it, and a tool's own error page or key never shows in a chat.

### 33. Artifacts as reworked

- **Rows:** page width, filters, Library. Built from the new design, which the owner has approved, not from today's app.
- **A new kind, "design":** a folder with `design.json` (one item a line) and one HTML file for each frame. Several frames on a canvas, moved, sized and written in by hand.
- **The canvas's files are shared.** They are taken unchanged from aere-browser ("Aere Browser/Agents/Artifacts/Canvas"), as is `design-cases.json` with its cases: designs, merges, file names. The spec is `docs/features/designs.md` there; the page and the app speak as it says (`ready`, `changed`, `load`, `waits`, `free`).
- **Joining changes:** a frame without a page stays unless this change took its page away; a frame that an agent removed stays when the person wrote in it; two new things with one id become two. An agent may write over a file that the person changed only after it has read that very file.
- Comments keep their number and place. Nothing is there for what the person can say in the chat: no "Build This", no "Ask for some" for dials, no house style. What is picked goes along with the message, and agents read earlier artifacts themselves.
- **What agents are told** is `SKILL.md`, and `designs.md` beside it for one who makes a design (`ArtifactSkill.designs`). Take the short texts there: they say what there is, not how to work.
- **Slides** are a design with `"slides": true` in `design.json`: pages of 1280×720 in the order of `frames`. `canvas-slides.js` loads between `canvas-hands.js` and `canvas-parts.js`, and the canvas also says `slide`. As PowerPoint: `slide-words.js` reads the words, `SlidesFile.swift` writes the file.
- **Documents** are written in by the person on the page itself. The page is made from the Markdown, each block with its place in the file (`data-at`) and its text (`data-md`); `#aere-state` holds the Markdown and the file's name. `doc.js` does nothing until `load({canEdit: true})`, then says `ready`, `changed`, `picked`, `ask`, `free` and `escape`. `ArtifactDoc.merged` joins the person's changes with an agent's; its cases are in `tools/canvas/doc.test.mjs` (`--fuzz` for made-up ones).
- The sandbox stays as strict as it is (`crates/loft-core/src/pages/artifact.rs`).
- **Designs are there:** `crates/aere-artifacts` (`design.rs` the file, `hands.rs` the joining of changes, `part.rs` what is picked) keeps them; `loft-core/src/design_canvas.rs` stands behind a canvas that is open (one page for each design, which stays while versions come), `project_designs.rs` pictures frames, takes comments and their answers, and plays; `loft-ui/src/project/design.rs` is the window's part. On the page that shows a version from before nothing can be changed, and comments are only on the latest.
- **Documents are there:** `crates/aere-artifacts` has today's reader for Markdown (`markdown.rs`) and its page (`render.rs`), piece by piece the same (`testdata/doc.html` is today's app's), because `doc.js` writes back only what that page says; `doc.rs` joins changes. A document that is open stands behind the same `design_canvas.rs` as a design, with less: its text is what changes. It opens by its card, not by itself. On its page only Aere's three scripts run, and nobody types in one that was cut for its size or isn't UTF-8.
- **Slides are there:** the same canvas and the same files as a design's; what an artifact *is* says its kind, not `design.json`. `aere-artifacts/src/slides_file.rs` writes the PowerPoint file: for each slide a picture of all but its words (`slide-words.js` takes them out of a page of its own, `SheetAs::Wordless`), and the words as text over it. `loft-ui/src/project/present.rs` shows them to a room, each slide the real page in its sandbox: in a window of its own over the screen, in a browser over everything in its one window. Whether a click is the slide's own or goes on to the next one, the page is asked (`ArtifactTakesPress`).
- **Beta 60 parity batch 2:** reply-to-message docked quote bar (`a6` Option A) and sent-reply ink tether (`a9` Option A) in `loft-ui/src/reply.rs` and `aere-ink` (`TETHER`, `TETHER_TRIMMED`); folded away catch-up pill (`a7` Option B) in `loft-ui/src/project/passing.rs`; whisper fold line for resolved non-denied permission history (`a8` Option A) in `loft-ui/src/project/perm_history.rs` (keeping denied and pending cards untouched); unified interactive canvas `design.json` `pages` tabs and `Interact`/`Edit`/`Comment` modes (default `Interact`) across `aere-artifacts/src/design.rs`, shared `assets/canvas/*`, `loft-protocol/src/artifacts.rs`, `loft-core/src/design_canvas.rs`, and `loft-ui/src/project/{design,artifact}.rs`.

- Handed over in four steps: 1. page width, filters, the page with all artifacts, cards as today's app has them (done); 2. designs (done); 3. documents written in on the page (done); 4. slides and PowerPoint (done).

## Only what today's app has

### 34. Only what today's app has, at first look

- **Rows:** `parity.md`, "In the Rust app, not in today's", the first list. One switch, `[ui] extras`, Settings ▸ General ▸ "Show all tools", off unless the person turns it on.
- **Easy to turn back.** That these are hidden was picked for a first look like today's app, not asked for by the owner, who was told and hasn't said yes or no yet. No code went away: with `extras: true` in `UiConfig`'s `Default` (`loft-config/src/lib.rs`) everything shows again, for everyone.
- **Off:** a chat's side panel is there once something was opened in it, and goes with its last tab; under an answer there is only whether it stopped or failed, and Retry for a message that never got to the agent; no ticks, pickers for worktree and branch (a new chat that gets a worktree still says so, with its branch), Merge, Create PR or clean-up offers, pull request mark, details, microphone, pins; "More" in a thread's menu; Shift-click picks one row. The suggested next message has a switch of its own, which is off too.
- **With the switch on, everything is in the command bar too** (`ui/palette.rs`, `ui/palette/extras.rs`), in the menus and among the shortcuts; with it off, in none of them (until 12-30 the command bar had them always). What stands under an earlier answer goes by the message there ("Fork after: …", which goes on with the same agent, "Copy the answer to: …", "Undo back to before: …"). In a phone's browser a button in the chat's header opens it. What is built from now on and isn't in today's app asks `theme::extras(cx)` wherever it shows, the command bar included.
- **Stays, since today's app has it:** Hand to and Merge into in a project's thread menu (there "Bring In…"), the thread's folder in the file manager, a chat's folders (behind the box's + since piece 47), "Try again".
- **Beware:** Settings ▸ Worktrees ▸ "Ask" asks by the picker. While that is hidden a new chat works in the project's folder.
- **Left as it was:** "Needs you", nested forks, the low-usage card, a row dragged beside a chat.

## Little, and never steering

The owner's rule (12-29): nothing of ours makes an agent behave in a certain way, fills its context, or leans on more of a harness than it must, so that Aere lives on as agents and harnesses change. What we tell an agent says what there is, never how to work. Each piece is held to it, and each review looks for it.

### 44. What every chat carries: `crates/loftd/src/mcp*.rs`, `docs/agent-tools.md`

- **Built.** agentloft's 54 tools, about 13,500 tokens and 1,125 of notes in every chat, are seven of about 950 and 50 ([agent-tools.md](agent-tools.md#ours-or-agentlofts)). Today's app carries about 1,480 in a plain chat, all in all.
- What an action takes is told when it is asked for. A test holds the list to its limit.
- Not tried: a real model with them. The programs of Codex, Claude Code and OpenCode are, with a stand-in for the model.

## New in today's app meanwhile

What is added to today's app is added here too. Built already: the coordinator hears at once (`tells_at` in `crates/aere-inbox/src/inbox.rs`): 1 s after a thread is done when no other works, 5 s after a failure or a question, and at most 20 s while others work (`MAX_WAIT_FOR_OTHERS`).

### 35. No fixed number of threads: `crates/aere-tools`, `aere-inbox`, `loft-core`

- The limit on how many of a project's threads run at once goes, and with it every refusal, counter and line that names it. The agents decide.
- What stays keeps the computer from running out of memory, by looking at the memory: while the system says it is short, turns go one at a time, oldest first; one always works, and none that runs is stopped.
- What was sized for six grows with the threads: messages a minute (for each sender and receiver), exchanges without the person, notes that wait, checks before merging.
- **Not counted as another round:** after a message that counted, one more within 2 minutes about each other thread that was at work then. The same thread again counts. A line about another thread's branch doesn't say who a message is about. The person's own message starts everything again.
- `skills/aere-projects.md` is the same file as in aere-browser.
- **Built** (`crates/loft-core/src/turns.rs`). Still to come, with the checks of what threads change alike: they are asked for one round at a time and kept per pair of commits, and a note names at most six threads.
- **Done when** forty threads of stand-in agents start, work and report side by side, and a thread for every note still comes to an end.

### 36. Projects' agents write to each other: `crates/aere-tools`, `aere-inbox`, `loft-core`

- After 35. Coordinators, threads and chats outside projects write to another project's coordinator by its name and get the answer back.
- The chat shows only the words, with "From the coordinator of “Browser”" over them. It is never the person's yes.
- Whether a project answers others unasked is a setting; taking a permission to answer back keeps the sender's address.
- If the other agent can't start, the person reads it in the chat that wrote: "The coordinator of “Site” couldn't start, so the message to it wasn't sent." The agent there gets no turn for it, and the same words may go again.
- **Built** (`crates/loft-core/src/project_tools/across.rs`, `docs/who-may.md`). Stricter here: a first message goes only to one that may do no more than the writer. Not tried with real agents yet.
- OpenCode's instruction line names the tool too. The spec is `docs/features/project-to-project.md` in aere-browser.

### 37. Agents that set themselves up: `crates/loft-core`, `crates/loft-ui`

- **Built, the first half:** an agent asks for tools, skills, instructions and models of its project, as on the Mac since aere-browser's pull request 465: [project-changes.md](project-changes.md).
- **Built, the second half:** an agent works on another of the person's machines with `ssh`, over the line they have anyway (464 and 503 there): [agents-on-other-machines.md](agents-on-other-machines.md). Not tried with real agents or two real computers.
- After the Mac has it. An agent proposes its own tools, skills and instructions for a project, and works on another of the person's machines over the secure line.
- It asks once in each chat before it works on another machine, and each time before it changes a project ("By themselves" and "Never" can be picked for a project). Every change shows, and can be taken back.
- It never changes its own permission mode. A key the person types never reaches the chat.

### 38. Each agent's plugins and skills: `crates/loft-ui/src/settings`, `crates/loft-harness*`

**Done** for Claude Code, Codex, Antigravity and OpenCode, with the Mac's follow-up (aere-browser's pull requests 463 and 484).

- One page for each agent in Settings, from its own marketplace, for all its chats; in a project "From your agents", where each can be turned off as far as that agent allows it.
- The spec is `docs/features/agent-plugins.md` in aere-browser. The code: `loft-harness/src/plugins.rs`, and each agent's own.
- **On the iPhone** (the Mac's `RemotePlugins`): switch, update and remove, and in a project "From your agents". What a phone may: [who-may.md](who-may.md#from-the-persons-other-machines). The code: `aere-wire/src/plugins.rs`, `aere-door/src/plugins.rs`, `loft-core/src/agent_plugins/afar.rs`. Not tried with a real iPhone. A phone sees only the agents that the person has Aere use (the Mac names all four). On a computer that has the engine without the app, a plugin whose picture is an SVG has its first letter: the app is what draws those.
- **Left:** on Windows "Move to Trash" has no Undo.

### 39. The phone changes settings: `crates/aere-wire`, `crates/aere-door`

- **Built.** The agents' settings, modes that never ask (only with a warning there and the phone's own unlocking), another agent for a chat, new folders, a project's instructions and models, and the person's own API keys: a phone sends one, and never gets one back.
- The wire is that of aere-browser's pull request 460 as merged (4f525c09), and each part is offered only to a phone, by a flag in the list of projects. What a phone may: [who-may.md](who-may.md#from-the-persons-other-machines). The code: `aere-wire/src/settings.rs`, `aere-door/src/settings.rs` and `jobs.rs`, `loft-core/src/device_settings.rs`. The 95 lines that the real app's code wrote are answered in `aere-door/src/tests/answers.txt`.
- **Own keys for Claude Code, Codex and Antigravity**, here and from the phone: [agents.md](agents.md#an-api-key-in-the-place-of-an-account).
- **How a project is set up** (icon, folders, tools, skills, plugins, what may be done without asking, a new start for its coordinator) and the archived projects: `aere-door/src/setup.rs`, `loft-core/src/device_setup.rs`.
- **Signing an agent in again** when its sign-in here ended: `loft-core/src/sign_ins_afar.rs`, [agents.md](agents.md#signing-in-again-from-the-iphone).
- **Not in it:** setting an agent up from the phone, and what a plugin's agents are called there. **Not tried:** a real iPhone, and a real sign-in.
- Alerts between phone and computer go the way of the Mac's pull request 435 (`RemoteAlertOffer.way`, `RemoteAlertPost`).

### 40. Streams between machines, and a yes for each device: `crates/aere-wire`, `aere-secure`, `aere-door`

- **Built.** The wire is that of aere-browser's pull request 464 as merged (bbf1e1f5): several streams of bytes at once on the line a device has already, each with words beside the bytes, an end for each direction, and a sender that waits while the other side is slow. `aere-wire/src/bytes.rs` holds that for both ends; its tests are `RemoteBytesUnitTests` of today's app.
- A stream has a kind, `terminal` or `screen` (nothing answers to the second one yet, piece 42), and each kind a yes of its own for each device. What that holds: [who-may.md](who-may.md#a-terminal-on-this-computer). The code: `aere-wire/src/grants.rs`, `aere-secure/src/gate.rs` (`sign_grants`), `aere-door/src/host/grants.rs`. The card and the row are in `loft-ui/src/settings/machines.rs`.
- **Not tried:** a real iPhone, a real Mac.

### 41. This computer's terminals on the person's devices, and theirs here: `crates/aere-door`, `loft-core/src/terminals.rs`, `crates/loft-ui`

- **Built.** A device sees the engine's terminals, opens one for a chat or a project, uses and closes it, and goes on where it was after its line was gone: `aere-door/src/host/shells.rs`, `loft-core/src/device_shells.rs`. The same for this computer with another machine's: `aere-door/src/reach/terminals.rs` keeps the stream, `loft-ui/src/workspace/machines/terminals.rs` shows it, under a chat or project there and on a page of that machine's own.
- Who used one last has its size. The others see it as it is there, and take it over by typing. One that comes back by itself takes it from nobody.
- A terminal says on the bus that it wrote something once in 4 ms at most (`Teller` in `terminals.rs`). Said for each time it wrote, `yes` filled the bus about eleven times a second, and all who listen, chats too, started over each time.
- `loft-ui/src/owner.rs`: Touch ID or the password before another machine's terminal is shown, and again once the screen was locked. macOS only so far; Windows Hello and polkit are left.
- **Differs from today's Mac app:** a window that is put away into the Dock doesn't lock them.
- **Left, small:** after a window here took a terminal and was closed, nobody answers a program's questions in it until somebody types. A terminal of a device's that ended keeps what it wrote (8 MB at most) until the next one is opened.
- **Not tried:** a real iPhone, two real computers, the Mac's question itself.

### 42. This computer's screen on the person's devices, to look at: `crates/aere-wire`, `crates/aere-door`, `crates/loftd`, `crates/loft-ui`

- After 40. H.264 pictures on a stream, made only when the line has room for one. While somebody looks: a red line around the display and a pill with the device's name and Stop, neither in the picture. Two devices at most, nothing behind the log-in screen, no picture kept.
- **Core, wire, protocol, door, UI and tests built** (`aere-wire/src/screen.rs`, `aere-door/src/host/screen.rs`, `aere-door/src/host/grants.rs`, `loftd/src/screen.rs`, `loft-ui/src/settings/machines.rs`, `loft-ui/src/settings/machines/allow.rs`): `Picture` / `PictureReader` / `ScreenPace` / `ScreenSightState`, per-device `Off`/`Look`/`Control` grant and wish card guarded by `just_came`, two-device cap, 20 s Stop cooldown, opening rate limit, overlay marks required before pictures leave, Stop pill always accessible outside Settings.
- **Left:** platform live H.264 capture and overlay windows — macOS (ScreenCaptureKit, VideoToolbox), Linux (PipeWire through the desktop's portal), Windows (Graphics Capture, Media Foundation). Until then `HostScreen::is_offered()` returns `false`.
- **Done when** today's iPhone app sees it, and a screen that stands still costs nothing.

### 43. Using that screen: mouse and keyboard

- After 42, and after the Mac has it. A yes of its own: Off, Look, Control. Presses that come from a device never answer Aere's own questions about devices.
- **Core, wire, protocol, door, macOS trust/crash-recovery and tests built** (`aere-wire/src/hands.rs`, `aere-door/src/host/screen.rs`, `loftd/src/screen.rs`): `HandsRule`, `HandsBudget`, `ScreenClip`, `HandsSender`, live `AXIsProcessTrusted` check on macOS (never `CGPreflightPostEventAccess`), atomic `screen-held.json` persistence (`0600`) and leftover release via `CGEventPost`, 1 s local-person priority, 2 s `Host::is_person_here` guard on device/permission cards, clipboard copy gated on live `Control` grant.
- **Left:** live macOS/Linux/Windows event injection and clipboard read wired to the capture backend, plus real device testing.

### 45. One message when the work is done: `crates/aere-inbox`, `loft-core/src/projects.rs`, `crates/loft-ui`, `aere-wire`

- As aere-browser has it (8902c2d9; `docs/features/coordinator-inbox.md`, sections 1 and 5; `ProjectInbox.swift`).
- The first line of a note to the coordinator says facts only: who still works, who waits for the person's answer, whether the person sees what is written now. No words tell it what to write.
- While others work, the engine marks its own note (`foldsAnswer`, kept, sent to the iPhone), and what the coordinator writes up to the next message or an answered question folds into that thread's line. Never by what the words say.
- **Owed:** from the first folded note until a turn of the coordinator's told the person, over a restart too; a turn that failed keeps it owed without asking again at once. When the last thread ends with nothing said, the newest folded answer unfolds, without another turn; only when there is none is the coordinator woken.
- After 10 minutes with some still at work one note, not while the person is away. A failure, or a thread that is stuck, is told at once. Away and all done: one notification.
- **Done when** the cases of `testThePersonHearsOnceWhenTheWorkIsDone`, `testAStuckThreadIsToldAtOnce`, `testAwayModeCatchesUpOnceAndQuestionsStillNotify`, `ProjectNoteLineUnitTests` and `PhoneChatRowsTests` have their like here.

### 46. The rest of a project's Context tab: `crates/loft-ui/src/project`, `crates/aere-kit`, `loft-core/src/project_context.rs`, `crates/loft-harness*`

**Done**, except agents' own skills and plugins (38) and where keys are kept (18). What today's app has on its main (read at `4f525c0`) and this one lacks, after 16 and 32. By the same thread, on top of the join of 31 and 32.

- **Spec:** `docs/features/project-tools.md` ("The agents' own tools"), `project-memory.md`; `Agents/Projects/Kit/ProjectSharedTools`, `ProjectSharedToolViews`, `ProjectToolViews`, `Memory/ProjectMemoryViews`, `MemoryNoteEditing`, `ProjectMarketCard`, `ProjectPluginCard`, `ProjectContextView` (`ProjectFolderRowView`); `ProjectSharedToolsUnitTests`, `AgentPaneE2ETests+ProjectInstructions`.
- **A note's menu,** on right-click and with the keys: Open, Put Back an Earlier Version (the newest ten, each with who saved it and when it was replaced), Show in Finder or its folder, Rename…, Delete Note. A rename keeps what an agent changed meanwhile, and the index's line follows (`aere-notes` does that already). Show only on the computer that has the file.
- **The agents' own tools, for one project:** "From your agents" under Tools and skills in the project's settings, read when it is opened, from the agents' own settings, without starting a server. A switch for each: off, this project's chats start without it, and nothing is written into an agent's settings. How each agent leaves one out is in the spec's table; Antigravity can't, and its row says so. What isn't there any more is forgotten.
- **Move Here,** from "Your Own Tool…", and **Move Back to …** in the tool's menu, with Undo: the only thing in a project that changes an agent's settings, and only by that press. Tried first; saved in the project before it is taken out there, so that it is always in at least one place; what the agent's settings say afterwards counts, not how its command ended; one at a time; never over a server that has taken the name since. What can't move says why.
- **Look:** a plugin's card takes the marketplace's place, and Back leads to it as it was left (search, page, how far it was scrolled); the selected page in a project's settings has the ink outline.
- **Folders,** in the project's settings: each one of git has a pop-up, "Own copy per thread" or "Work right in it", also in its menu; one that isn't of git, or that threads work right in, says "Threads share this folder". It counts for new threads, those that exist keep where they work. A folder that is gone says "Can't find this folder" and has "Locate…", which puts another in its place and keeps the mode where that one is of git. The new place goes through `Core::picked` like any folder, and a yes to the old one's files is none to the new one's (`Core::works_on`).
- **Not:** what agents bring along as skills and plugins, and the switches for those: 38, which puts them into the same "From your agents" that this piece makes for their tools. Where the keys are kept: 18.
- **Differs from today's app on purpose:** today a key stands on the command line of an agent's `mcp add` while a tool moves back. Here nothing secret goes on a command line, where other accounts could read it. A tool with a key goes back another way, or stays and says why.
- **Reviews:** security, by two reviewers who don't see each other's findings: this reads and changes the agents' own settings. No key from them in a log, an answer to a client or an argument; whether a phone or an agent may ask for any of it (`docs/who-may.md`: no).
- **Done when** the spec's cases have their like here with stand-in agents, moving there and back leaves an agent's settings as they were, a move that is cut off at each step leaves the tool in at least one place, and `real_agents` shows that Claude Code, Codex and OpenCode start a project's chat without a tool that is off, and another chat with it.
- A project that is deleted from a phone or another machine (`RemoveProject`, no Undo) stays while it has a tool that moved into it from an agent's settings, or while its tools can't be read: "It has a tool that moved into it from your agents. Delete the project on its own computer." The sheet on its own computer names what can't be read, too.
- A tool that is turned off or on for one project, moved into it or moved back reaches its open chats: each starts its agent again, with the same conversation, as soon as that has nothing under way. Until then the row says "Off in this project once 2 chats are done" (`ProjectContext::agents_tools_still`).

### 47. Folders in any chat: `crates/loft-core/src/chat_folders.rs`, `thread/folders.rs`, `crates/loft-ui/src/workspace/add_menu.rs`

- The + of the box has Files, Images and Folder. Folder turns into the chat's folders, a search and the system's own panel; a folder of the chat's has a page of its own. Nothing about folders stands under the box. Any chat has it at any time: outside projects, a coordinator's, a thread's.
- **An added folder is this chat's alone** (`Thread::added`), until "Add to …" gives it to the project. *Always allow in this project* doesn't reach into it (`allowed_here.rs` asks `projects_folders`, never `further_folders`).
- **Never while a turn runs, nor while something the agent left running would be lost:** a new folder in the middle of a turn ends the turn in Claude Code and Antigravity. The folder waits (dashed), then the agent's process is ended and the next message goes on with the same conversation.
- **What an agent answers about a folder that is taken away can't be believed:** Antigravity 1.6.5 says yes and reads on in it for as long as its process lives. So for every agent the process ends first. Until then the folder stands in the list as "Still open", and a press keeps it.
- **An ACP agent gets a new chat's folders right after `session/new`, with `session/resume`:** what Antigravity 1.6.5 was given in `session/new` stays open to that session for good, in a new process too. An agent that can't resume a session in which nothing was said (Claude Code's adapter) begins another one with them. `begin_session` in `crates/loft-harness-acp/src/translate.rs`; the agent's name plays no part.
- What a folder brings along (hooks, tool servers) is asked about as for a project's. Nothing is told to the agent.
- A git folder gets a copy of its own per chat, made with the first message that needs it, unless the person chose their files. A folder that isn't in the commit a copy starts from (ignored, not committed, on another branch) is worked in as it is, which the chat says once. It goes with the chat; the person merges its branch. Nobody asked git for that copy, so no hook runs for it (the repository's nor the person's own), and a filter, or a program to sign in with, of the repository's own settings only after a yes. Without that yes a copy may start from an older version, which the chat says. (So it is for all that the engine asks git by itself.) A setup command of its config does, in the copy, after a yes of its own.
- **A new folder reaches the agent only with a message:** started for a question alone (its list of models), it gets none it hasn't had. Taken out before, the folder was never open to it. For the same reason every chat keeps a process of its own.
- **Open:** a phone can't change a chat's folders until `aere-wire` has a message for it (the Mac's and the iPhone app's side comes first). OpenCode is not tried with a real turn, nor are the agents' own auto modes. An agent that can't go on with an earlier conversation isn't ended for a folder: one that comes or goes waits until its process ends.

### 48. Cards and their buttons: `crates/loft-ui/src/buttons.rs`

As today's apps have them since aere-browser's pull request 475; the owner picked them from mockups. The rules: `docs/design/cards-and-buttons.md` there.

- The outline and the checker shadow belong to the card only. One main action, filled with ink, bottom right; other answers in a soft tint; extras bare, at the far left, as icon and word; Stop is the same red ring everywhere; closing is an x at the top right.
- Many or long choices, such as an agent's permission question, are numbered rows with the agent's own words. On a card with a picture the buttons lie on the picture, shown when it is pointed at or reached by the keyboard. Copy answers on itself: "Copied".
- One set of kinds in one file ([`buttons.md`](buttons.md)), for cards, sheets, settings and notices; clippy refuses others. What guards a press (`just_came::guard`, `claims_press`) and the keys stay as they are.
- The coordinator's "Needs you" card has its buttons from the left, the main one first, as today's app does.

### 49. The window looks as today's Mac app: `crates/loft-ui`

From the first try by hand on a Mac (2026-12-29). The owner wants the Mac first, and the same look and use as today's app.

- **Seen there:** a plain background and coloured window buttons, where today's app has dotted paper, framed panes and buttons it draws itself; a project's page doesn't show its folder under the box, and Cue is smaller and off to the right; the buttons in New Project are flat; the clock at the bottom left opens Automations, while the same clock at the top is for history; in a window 1024 points wide a project's side panel covers half the message box.
- **How:** today's app is the measure, its code and pictures (aere-browser: `Aere Browser/Agents`, `docs/features`, `docs/design`, the pictures of its merged pull requests). Both side by side at the same sizes: 1024, 1240 and 1600 points wide, light and dark. Go through every page a person sees in the first hour: first start, a new chat, a busy chat with steps, a permission, a question and a plan, the sidebar full and empty, a project's page with its threads, New Project, the marketplace. Write down what differs, mend it, and put what is left into `parity.md`.
- **Beware:** light first: a background is painted once and kept, nothing animates at rest. New buttons only from `buttons.rs`.
- **Done:** the frame (`workspace/frame.rs`), the Mac's window buttons (`window_buttons.rs`; the system's own stand outside the window), the project's page before its first message and the box beside its panel (`workspace/project_hero.rs`), Cue's size and place, New Project, Automations in the command bar and behind the extras. The buttons in New Project are flat in today's app too, since piece 48.
- **Moving the window** on a Mac is our strips' own doing (`title_bar.rs`, `app_owns_titlebar_drag`), so that a press on a button, ours or another in the strip, never does it and answers at once.
- **Open:** looked at on Linux only, with the Mac's buttons turned on there. To try on a Mac: a press on our buttons, moving the window by every strip, double-clicking one, full screen, and whether VoiceOver finds the system's three buttons as well (piece 51). The green one has no menu on hover, as in today's app.
- **Open on Windows:** its buttons reach over the frame into the corner, and the edge moves the window (`workspace.rs`). Not tried there.

### 50. Settings as today's Mac app has them: `crates/loft-ui/src/settings`

**Built.** The window is as large as today's (900 × 700, at least 900 × 640) and has its sidebar: search, the app with its version, then General, Appearance, Shortcuts | AI Agents, Plugins & Skills, Your Machines | More, each with today's drawing on a tile of its group's colour (`sidebar.rs`, `assets/settings`). A page has Back, its title in the pen's font, and headings over boxes with a row for each setting (`look.rs`: a new page is made with `self.boxes(p)`).

- **More** (`more.rs`) has the pages that only agentloft had: Chats, Projects, Worktrees, Voice, Browser, Usage, Themes & Fonts, Web Access. "Remember across chats" went to AI Agents ▸ What agents can do, where today's app has it.
- **Search** (`find.rs`): the settings by the name in their row, every shortcut, every agent and page. All the words, in any order, those with them in their name first. A hit opens the page, scrolls to the row and lights it up, on Usage and Web Access once the engine has said what stands above it. The command bar's settings do the same. A new setting gets a line in `FINDABLE`, with exactly the words of its row; a test opens every one but the two that wait for the speech engine. What is on an agent's own page, in Plugins & Skills and in Your Machines is found by the page.
- **Keys:** ⌘W and ⇧⌘W close the window (what was typed in a field is kept), ⌘F goes to the search, ⌘[ back. They are the person's own if they changed them (`WINDOW` in `keymap.rs`). What is typed is kept with the window's own close button too, a theme's name and colours and a project's new name in its card among it. What isn't taken (a port that is no number) keeps the window open once and says why; closing again closes. The arrows go through the pages and through what was found.
- **It opens where it was** while the app runs, but never by itself on a page that begins something (`Section::begins_something`): AI Agents, Plugins & Skills, Usage and Web Access start programs or ask the network, and in Your Machines another machine may ask. It opens on General then, and the arrows open these pages only once they rest there for a moment.
- **A shortcut that waits for its keys** takes them from every window, so it stops waiting when the window isn't in front any more.
- What today's Settings have and these don't is in `parity.md`, part 8.

### 51. VoiceOver and the keyboard: `crates/loft-ui`

- **Seen on the Mac:** in a chat, macOS sees only the window and its three buttons. The first start's buttons are there.
- **How:** GPUI has it (`gpui-pre`, `_accessibility.rs`): roles, names, values and actions on elements. First what a person needs for a whole chat: the sidebar's rows, the messages in order, the box, Send and Stop, every card that asks something with its answers, menus, settings. Words as today's app says them. New lines are announced sparingly, a request always. It costs nothing while no reader is on. A test walks the tree of each page and fails when something that can be pressed has no name.
- **Built** (`ui/reader.rs`, `reader/press.rs`). Every page is there for a reader: the chat's words a paragraph at a time, "Earlier messages" and "Later messages" where only the rows in sight are built, each card with all it asks and its answers, menus, the lists arrows go through. Said by itself, once and on whatever page: what an agent asks, its answer when it is done (the first 400 letters), another chat that needs the person, notices, Undo. Tab goes all the way round each page and brings what it goes to into sight; Return and Space press it.
- **A reader's press** is GPUI's pretend pointer at the middle of a control, wherever that is. What is drawn by hand looks first whether it is there, and is scrolled into sight if not. A card that asks takes such a press only on its own answers.
- **Seen on GitHub's Mac** (`mac-app.yml` writes what a reader is told of each page into its log): 34 to 100 things on each of 12 pages, none without a name. At rest the app uses the same with and without it.
- **Only a Mac with VoiceOver at hand shows:** how it all sounds and in what order its cursor goes, the rotor, whether announcements interrupt each other well, Full Keyboard Access, and how "expanded" and "selected", told as values, are spoken.
- **Left:** what is inside the terminal, a web page, a device's screen and an artifact isn't read; a gpui-kit button that is covered or scrolled away is still pressed where it stands; Tab brings a row of Settings into sight, but not yet everything on other long pages; the kit's icon buttons say their name again as help.

### 52. Agents go on once the app is closed: `crates/loft-app`, `crates/loft-ui`

- **Is there** (`loft-ui/src/keep_working.rs`, its first lines say how): on a Mac, ⌘Q while an agent works or waits closes the windows and takes the app out of the Dock. Its mark in the menu bar has today's picture, words and menu ("Answer “name”", "Open Aere", "Quit and Stop Agents"); three minutes after the last agent is done, "Your agents are done" comes and the app goes. With the last window closed and the app still in the Dock, the mark is there while there is work. The switch is "Stay reachable" in Settings ▸ Your Machines (`threads.keep_working`, on from the start); off, quitting stops the engine with its agents, on every system. A chat that goes on by itself when its plan's limit resets counts as working.
- **When the engine goes:** with the switch off as the app ends, and with "Quit Aere" in the mark's menu, unless another app is open on it, a window over SSH included (`ShutdownReason::AppEnds`). Then it ends 10 seconds after the last of them is gone, or with the switch on once nothing has been at work for some minutes (`loftd/src/apps.rs`). "Quit and Stop Agents" ends it for all; a window that is still open then starts it again, without the turns that ran.
- **Other than today's app:** with the switch on, the Dock's own Quit, logging out and a restart end the app, not the engine, so its agents go on (as with every quit on Linux and Windows).
- **Awake:** `aere-door::awake` behind `threads.keep_awake` (default off, local-only; refused for remote clients), preventing idle system sleep only while `door_status.is_sharing` and releasing immediately when sharing stops, the setting turns off, or the daemon shuts down. macOS holds `IOPMAssertionCreateWithName` (`PreventUserIdleSystemSleep`), Windows calls `SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED)` on a thread of its own, and Linux keeps `systemd-inhibit --what=idle ... cat` alive with an open stdin pipe (quietly skipped if absent). Settings ▸ Your Machines has the "Keep this Mac awake" toggle ("Keep this computer awake" on Linux and Windows), wired through `threads.keep_awake` and `Request::ReloadConfig` so the engine follows it in place.
- **At login (2027-01-02):** `loft-config/src/login.rs` registers the computer's login item (macOS per-install LaunchAgent plist with legacy `SMAppService` cleanup, Linux XDG autostart, Windows per-user Run, taking back only its own); `loft-app` detects macOS's `kAELaunchedAsLogInItem` or `--background`, starts the engine out of sight and pops no window (`ui/keep_working.rs::comes_up_away`). Not tried at a real login.
- **Afterwards:** the notification area on Windows and on Linux desktops that have one, with the same menu (another `Desk` in `keep_working.rs`).

### PR 516–518 parity and strict Rule 7 (Antigravity)

- **Strict Rule 7:** removed `--dangerously-skip-permissions` from Antigravity's `build_args` and `permission_mode_requires_restart` (`loft-harness-acp`).
- **PR 516:** Aere Agents already uses `"agentloft"` as its MCP server name (avoiding collision with global Connect `"aere"`). Canonical/symlink deduplication added to `further_folders` (`named_projects.rs`) and ACP `additionalDirectories` (`loft-harness-acp`). Equal coordinator/thread standing rules in `allowed_here.rs`, adding `Allowed::ProjectTools` (strict allowlist restricted to `agentloft`; read-only vs mutating/spawning separated for `PermissionMode::ReadOnly`; `pass_on` gated on the person's latest message; never `project_setup`, cross-project `message_thread`, `resolve_thread(stop: true)`, or external MCP servers), checking `goes_further`/`blocked_path` first, Antigravity `MCP Tool` envelope parsing (`agentloft` only), and benign `run_command` metadata fields (`BypassSandbox: false` only, never `IsDaemon`).
- **PR 517:** added optional wire-prep fields `isBoolean`/`line`/`takes()` on `PickOption` and `macSharesAll` on `Projects` in `aere-wire` (not yet emitted/consumed in `aere-agents`). `aere-door/src/host.rs` already exposes desktop-to-desktop capabilities unconditionally (left untouched while piece 42/43 merges); `loft-ui/src/image_preview.rs` already supports clickable image previews locally and remotely.
- **PR 518:** ACP `current_mode_update` (`modeId` fallback, choice validation, skip while switching); Codex `item/permissions/requestApproval` with full bidi-stripped grant display (shared `loft_protocol::command_text::clean_display`) and decline-only with capped `grant_lines`/omitted `input` when cut (`loft-harness-codex`, `loft-ui/src/ask/permission.rs`); bounded `availableDecisions` round-trip (`MAX_APPROVAL_DECISIONS = 16`, fail-closed when all entries are filtered out, permanent-rule disclosure without hiding multiple amendments, never sending unvalidated `proposedExecpolicyAmendment`, never dropping `decline`/`cancel`, never truncating amendments over 90 chars, skipping `action: "deny"` network amendments, `humanCommand` restrictions); `serviceTiers` ("Speed") protocol types and translator sticky-tier reset logic (live UI/RPC picker deferred).

### Beta 60 parity batch 1 (`a3`, `a2`, `a4`, `#5`, `#1`)

- **Concentric Twin Rings plan usage (`a3` Option A, matching `aere-browser` PR 525):** pure clock-free state selection in new Aere-authored Apache-2.0 `crates/loft-ui/src/usage_ring.rs` (adding no new GPL API surface from `loft-ui` into `aere-limits`; per `docs/rules.md`, `loft-ui` remains Apache-2.0 while intentionally linking existing `aere-*` GPL-3.0-only crates inside the combined GPL-3.0-only app), wired into `info_cards.rs` (`id`, `has_percent`, `resets_at_ms`), `store.rs` (unified `fetch_plan_limits_with` coordinator sharing `(auth_gen, seq, plan_limits_inflight)` across header/popover/wake and always releasing the owning inflight slot on any reply, deduplicated background fetch on thread/account transitions, one-shot `resets_at_ms` refresh timer targeting only meters newly due at that wake with zero idle polling/animation), `usage_card.rs` (`twin_ring`, normalized cumulative project token totals, `All agents ›` link, expired text-only meter guard), and `workspace/header.rs` (accessibility value + tooltip).
- **Global Model & Live Per-Model Effort Defaults (`a2` Option A, matching `aere-browser` PR 526):** optional `coordinator_model`/`coordinator_effort`/`threads_model`/`threads_effort` fields on `HarnessConfig` (`loft-config`), wired into `loft-core/src/project_models.rs`, `agent_limits.rs`, `automations.rs`, `projects.rs`, and `thread.rs` (`seat_new_with_effort` resolves precedence before assigning `effort` so ordinary `default_effort` never shadows role effort and a same-harness coordinator never inherits project thread `d.effort`; cold model caches fail closed until live metadata arrives and validates before launch), `Project defaults` section in `loft-ui/src/settings/agents.rs` and `settings/find.rs` with live provider-grouped models (`OpenCode Go` above `Free`), effort picker hidden when unsupported and reconciled on model change, and centralized `ensure_models` sign-out gate + atomic `bump_auth_gen` clearing of cached models/limits and in-flight slots (`models_loading`, `plan_limits_inflight`, `probe_seq`) in `store.rs` / `agent_setup.rs`.
- **Compact Question Cards (`a4` Option A), Pretty Permission Details (`#5`), & `Shift+Enter` (`#1`):** `.line_clamp(2)` visual clamping with unconditional `More…`/`Less` toggle on non-empty questions (preserving bounded original line breaks when expanded), per-project generation-sequenced artifact cache (`project_artifacts_gen` in `store.rs`) backing project-validated artifact reference chips (`a1`, `a4`, … opening exact `ArtifactId`s; unresolved tokens remain text), and `View thread ↗` link in `project/cards.rs`; canonical escaped JSON disclosure (`disclosure_of`) across ordinary, held, `project_files`, and diff-only approvals with supplemental pretty view for native JSON containers and fail-closed Allow-decision withholding (`is_card_incomplete` + `allowed_decisions`) whenever any payload is malformed, oversized, cut, or ungated in `ask/permission.rs`; `Shift+Enter` newline handling wired across the remote machine composer (`workspace/machines/transcript.rs`), New thread card (`project/new_thread.rs`), and side chat (`btw.rs`) alongside the main composer, with regression coverage in `workspace/box_window_tests.rs`.

## What today's Mac app still needs

What this app has first and today's Mac app should have too, so that the two stay the same. Whoever brings it there takes the line out.

- **Undo says what else goes** (piece 29): when the agent of a deleted chat deletes its own copy of it once Undo is over, the line says so: "Deleted “x”. Codex deletes its own copy too." Only when that is really so.
- **A question that only sounds like ours** (piece 24; the iPhone app too): the engine marks its own request for a secret with `isStored` (`aere-wire/src/question.rs`). Only then may the first line look like a place where the secret goes; an agent's own hidden question says that it goes to the agent.
- **No key on a command line** (piece 46). While a tool moves from a project back to its agent, the Mac runs the agent's `mcp add` with the key among its arguments, which other accounts on the computer can read. The Rust app gives it to Claude Code on its standard input, to Codex through its app server, and writes it into OpenCode's and Antigravity's own file. So a web address with a key can go back to Codex too.
- **A move that is cut off** (piece 46). When the tool or its project is deleted while it moves, the Rust app gives it back to every agent it came from, also when one of them refuses, and keeps it in the project when one did.
- **A tool that a permission rule or a hook names stays** (piece 46). In a project its tools are called otherwise, so a rule like `mcp__github__delete` or a hook for `mcp__github__.*` in Claude Code's, or `github_*` in OpenCode's settings would count for nothing. The Rust app says so in the place of Move Here.
- **What goes with a deleted project** (piece 46). A tool that moved here is nowhere else any more. The Rust app's question before deleting a project says "2 tools that moved here from your agents"; the Mac's doesn't.
- **A tool Claude Code can't leave out** (piece 46). One with a space or a dot in its name, or any when Claude Code is started with a settings file of the person's. The Rust app says "can't be turned off for one project". The Mac offers the switch for every name (whether it then works there was not tried).
- **What came with a plugin is looked at whatever its agent said** (piece 38). When Claude Code or Codex says that adding one failed or took too long, it may be there all the same, with more than its page showed. The Rust app looks then too, and turns it off.
- **One plugin that brings another** (piece 38). A plugin's `dependencies` are on its page, and the Rust app doesn't add it: nobody could see what the other one does.
- **Comments stay** (piece 38). What is taken out of OpenCode's or Antigravity's settings file leaves the comments beside it.
- **A project's tools when it is deleted from a phone, and a tool turned off while a chat is open.** Read the Mac's code first: whether a project deleted from the iPhone takes moved tools along unsaid, and whether an open chat keeps a tool that was turned off. (piece 46; not looked at here.)

## To try when the two are compared

From today's apps, for whoever compares:

- **A chat follows its end until the reader moves it up** (aere-browser PR 456, bugs-and-lessons #2486): after that no broken line, question, failed message or new text pulls the reader down.
- **On the phone** (PR 456): Allow and Don't Allow are there at once; a request that was cut can't be allowed there, so `isCut` and the whole text keep being sent. Face ID before allowing is the phone's own switch: the engine never counts on it.
- **The working mark** is the ink trail "Paper Feed" on the Mac and the phone: the pen stays at the right, the paper slides, it rests while something waits for the person and stands still with Reduce Motion.
- **The settings gear** was redrawn on the Mac and the phone, because it read as a sun: six teeth, 24 by 24, one pen, stroke 2.2, round caps and joins: `M9.9 5.4L10.3 2.3L13.7 2.3L14.1 5.4A7 7 0 0 1 16.7 6.8L19.6 5.7L21.3 8.6L18.8 10.5A7 7 0 0 1 18.7 13.7L21.3 15.2L19.4 18.3L16.9 17.1A7 7 0 0 1 14 18.7L13.6 21.6L10.2 21.6L9.9 18.6A7 7 0 0 1 7.1 17.1L4.5 18.2L2.9 15.3L5.2 13.5A7 7 0 0 1 5.3 10.5L2.7 8.6L4.6 5.7L7.3 6.9ZM12 9.1A2.9 2.9 0 1 0 12.1 14.9 2.9 2.9 0 0 0 12 9.1`. Use it wherever this app draws its own.

## Later

- Bringing chats and projects of today's Mac and Linux Aere over.
- The Mac browser and the iPhone app as clients of this engine (in aere-browser).
- Every real agent on a real account on each system, with Sanskar's sign-ins.
