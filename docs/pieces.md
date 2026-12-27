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
- **Look at** `crates/loftd/src/mcp.rs` for agentloft's own tools (`spawn_thread`, `wait_for_threads` and more). Where one does the same as ours, write into this page which of the two should stay and why.
- **Done when** the lists are the same bytes as the recorded ones, the same bytes on every run, within the token limits, and a random or hostile input never gets further than a refusal.

## Start when the base is on main ([pull request 1](https://github.com/sskarz/aere-agents/pull/1))

### First, because nobody may use it before

### 6. An agent can't get past the approval question: `crates/loft-harness-acp`

Its own tools are recognised by the title an agent shows (`translate.rs`, `mcp_tool_name`), so any agent can name a step like one of ours and is let through. Recognise a call by where it came in, never by what the agent says about it. Then look for the same mistake in `loft-harness-claude` and `loft-harness-codex`. **Done when** a stand-in agent that lies about titles, kinds and names is asked about every time, on all harnesses.

### 7. Who may control the engine: `crates/loft-client`, `loftd/src/conn.rs`, `loftd/src/mcp.rs`, `loft-core/src/agent_limits.rs`

Today every program of the same user can do everything, agents included. Give each agent's connection a key of its own for its session (handed over without showing in arguments, logs or saved files), with a role that reaches its own thread and what its project allows. The app proves itself with a key only the person can read. Every request the daemon knows is listed with who may make it, and a new one is refused until it is listed. **Done when** a test goes through all requests for each role, and an agent can neither answer its own approval, change settings, nor read another project. Say plainly in the docs what this can't stop: a program that runs as the person, outside any sandbox, can read the person's files.

### 8. No website, no tunnel, no calls home: `cloud/`, `loftd/src/web/`, `loft-config`, `loft-web`

Take out the author's website, the account, the tunnel and everything that contacts them; the look for agentloft's newest release (`loft-core/src/lib.rs`, `check_app_update`); the prices fetched at start from models.dev only when they are shown, and not at all when the person turned them off. Keep what serves a browser on this machine, off by default. **Done when** a test starts the engine, runs a chat with the stand-in agent and shows that nothing tried to reach the network.

### 9. The browser tools ask first: `loft-core/src/browser.rs`, `thread.rs`, `crates/loft-browser`

They never ask, and all agents share one signed-in profile. Bring them under the same approvals as other steps, with a profile for each project. **Done when** a page or an agent can't act on a site the person didn't allow, in tests.

### 10. The smaller security findings

Checks (`workbench.rs`) run commands from files an agent can edit: ask when they changed. Git arguments that start with `-` (`loft-git/src/worktree.rs`). Text from agents that reaches the clipboard through the terminal (OSC 52). The login environment kept in `run/login-env.json`, and keys in `config.toml`. Unreadable lines from Claude written to the log; logs that never rotate; queues without a limit. And read what nobody has yet: `unsafe` in `loft-sim`, the video code, the document readers in `loft-docs`, `loft-store`. One pull request each.

### Then the engine

### 11. Agents as Aere treats them: `crates/loft-harness*`, `loft-core/src/thread.rs`

Aere never changes how an agent behaves. Off by default: compacting while idle, suggesting what comes next, a standing note to Codex, `--allow-dangerously-skip-permissions` for Claude Code. Modes, models and commands are read from the agent, never written into the code. Add Copilot and check Antigravity and OpenCode against `Aere AgentKit/AgentAdapterCopies` and the rest of today's list. An agent that has nothing to do is ended after a while and comes back with the next message (today: 10 minutes; not while something runs in the background).

### 12. The coordinator, notes, artifacts and tools in the engine: `crates/loft-core`, `crates/loftd`

After 2 to 5 and 7. A project has a coordinator that stays, is woken by its threads and works with no window open. Puts `aere-inbox`, `aere-notes`, `aere-artifacts` and `aere-tools` in. Several pull requests, one for each. **Done when** a stand-in coordinator starts three threads, hears from each and answers, nobody connected, and a restart at any point loses nothing and repeats nothing.

### 13. The door for the iPhone and other machines: `crates/aere-door`

After 1 and 7. Speaks today's language (`aere-wire`) over the secure line and over SSH, and turns it into the engine's own requests. It has the sockets and the clock for `aere-secure`, whose first page says what whoever uses it has to do, and finds the other machines (Bonjour, Tailscale). A phone may do what `aere-wire` lets it. **Done when** the recorded lines of today's iPhone app are answered as the Mac answers them, and a device nobody allowed gets nothing.

### Then the app and the way to people

### 14. Our name: the whole workspace

Agentloft becomes Aere Agents wherever a person or the system sees it: program names, folders, socket, app ids, icons, texts. The crates keep their names, so that agentloft's fixes can still be merged. The app's "Apache-2.0" (`xtask`, `loft-ui/src/workspace.rs`) becomes the whole's GPL-3.0. Small, touches much, so it goes in alone and quickly.

### 15. The look: `crates/loft-ui`

Aere's ink look, light and dark, motion, few words. **Spec:** `docs/features/logo-and-design-system.md`, `smooth-transitions.md`, `less-text`; `Aere Browser/Design`; `phone/Shared/Ink.swift`. Mockups are Sanskar's to pick before it is built.

### 16. Projects in the app: `crates/loft-ui`

After 12, on 15. The project's page with its coordinator and threads, the question cards, notes, artifacts with versions and comments.

### 17. First start and settings: `crates/loft-ui`

On 15. Setting up agents, signing in, connecting a phone or another machine. Few choices, few words.

### 18. Installers and updates: `packaging/`, `xtask`

Signed updates, and packages for Linux, Windows and Mac made as test files by GitHub's machines, each with `LICENSE`, `LICENSE-APACHE` and `THIRD_PARTY_NOTICES.md` inside. Publishing anything needs Sanskar's yes, each time.

## Later

- Bringing chats and projects of today's Mac and Linux Aere over.
- The Mac browser and the iPhone app as clients of this engine (in aere-browser).
- Every real agent on a real account on each system, with Sanskar's sign-ins.
