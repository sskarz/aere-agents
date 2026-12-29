# Today's Aere Agents and the Rust app, side by side

What the agents part of today's Mac app (Aere Browser, `aere-browser` at `0a683151`) does, and what the Rust app does instead.

- **Rust code read:** pull request 27 at `77298e8`.
- **How:** by reading the code and docs of both. Nothing was built, run or seen on a screen, so looks, distances and movement are not judged here. "Has it" means that the code is there, not that it was tried.
- **Left out:** browser-only features, the iPhone apps, the keyboard.
- **In work** = being built by others now: a project's Context tab, plan cards and a thread's status line in the app, agent and model for threads as one setting. The Context tab's branch wasn't read.
- **Size:** small = up to a day's piece, medium = a pull request of its own, large = several. These are guesses from the code.
- **Blocks** = would someone comparing the two by hand run into it at once, so that comparing before it is done makes little sense?
- **Paths:** today's are under `Aere Browser/Agents/` or `docs/features/`; Rust's are under `crates/`, and `ui/` stands for `crates/loft-ui/src/`.

| | Rows | Block the comparison |
|---|---|---|
| Has it | 44 | 0 |
| Differs | 42 | 28 |
| Missing | 29 | 16 |
| In work | 3 | 3 |
| **All** | **118** | **47** |

**Whoever finishes a row changes it here in the same pull request**: "Has it", and no in the last column. Which piece a row belongs to is in [`pieces.md`](pieces.md), 22 to 33.

## 1. Window, sidebar, getting around

| What today's app does | Rust app now | Size | Blocks |
|---|---|---|---|
| Agents are one side of the browser's sidebar, "Tabs \| Agents", ⌘J (`agents-redesign.md`) | **Differs** by nature: a window of its own with only the agents' side; ⌘J opens the side panel (`ui/workspace/sidebar.rs`) | small | no |
| "+ New chat", ⌘N: a chat outside projects (`Projects/AgentsSideRows.swift`) | **Has it** (`ui/workspace/sidebar.rs`). ⌥⌘N, which today's app has no use for, starts a thread in the project that shows | – | no |
| Projects list: stamp, name, red count of what needs the person, ··· menu (`Projects/ProjectSectionView.swift`) | **Has it** (`ui/workspace/side_lists.rs`, `side_menus.rs`): what the menu still lacks belongs to other rows (coordinator, archive). Pinning is under "More" | – | no |
| "Archived" projects with their count under the list, archive and bring back | **Has it** (`ui/workspace/projects.rs`, `ui/workspace/side_lists.rs`) | – | no |
| Chats list: agent's logo, title, how long ago, last used first, all of them | **Has it** (`ui/workspace/side_lists.rs`). A chat with something new isn't marked in the list, as today | – | no |
| Every connected machine has its heading, with its projects and chats, fold, "Show 12 more", "asleep" (`your-machines.md`, `Projects/MachineRows.swift`) | **Has it** (`ui/workspace/machines/rows.rs`; the page of a project or chat there, with its question cards, is `page.rs`, `transcript.rs` and `ask.rs` beside it) | – | no |
| Right-click on a chat: Open, Rename…, Close, Show Files in Finder, Delete | **Has it** (`ui/workspace/side_menus.rs`): agentloft's own entries are under "More". "Show Files" outside a Mac | – | no |
| Double-click a row to rename it | **Has it** (`start_rename`) | – | no |
| Cue in the sidebar shows at work, needs you, done; hover shows more (`cue-mascot.md`) | **Has it** (`ui/workspace/cue_button.rs`, `aere-cue/src/peek.rs`), at the foot of the sidebar. His hello when a pane opens is left out: here it is always open | – | no |
| Search Threads ⌥⌘F in a project: title, report, task, agent, PR, branch, artifacts (`Projects/ProjectThreadsPanel.swift`) | **Differs**: one search over all titles and messages in the sidebar, ⇧⌘F; none in the panel; no artifacts, branch or PR | medium | yes |
| Command Bar: open a project or an artifact, New Project, "@claude …" starts a task (`agents-redesign.md`) | **Differs**: ⌘K palette with threads, messages, commands and settings; no artifacts, no "@agent …" (`ui/palette.rs`) | small | no |
| Shortcuts: ⌘W close chat, ⌥⌘P project panel, ⌥⌘F search threads, Esc or ⌘[ back | **Has it** (`ui/keymap.rs`, `ui/workspace/leaving.rs`). No keys are given twice | – | no |
| Shortcuts can be changed in settings | **Has it** (`ui/settings/shortcuts.rs`) | – | no |

## 2. New chat and the chat's header

| What today's app does | Rust app now | Size | Blocks |
|---|---|---|---|
| New chat page: "What should we work on?", wide box in the middle (`Pane/UI/AgentPaneNewChat.swift`) | **Has it** (`ui/workspace.rs`, `hero`); the box's grey words differ ("Ask a question, or describe a job…" today) | small | no |
| "Recent": the last five chats with their state, under the box | **Missing** | small | yes |
| Four plain chips in the box: agent, model, permissions, thinking; they shorten when narrow (`agent-experience-page.md`) | **Differs**: one button (logo, model, effort) that opens one window with agents as tabs, models, an effort ladder and the mode (`ui/model_picker.rs`) | medium | yes |
| Permission names and their one-line explanations (`Pane/UI/AgentPanePermissions.swift`) | **Differs**: "Read-only (plan)", "Ask before acting", "Auto-accept edits", "Auto", "Full access", "The agent's own default" (`mode_label` in `ui/workspace.rs`) | small | yes |
| Folder line: any folder, recent ones, search for folders, Own copy or Your files, Show in Finder, New Chat in Another Folder (`agent-chats-and-folders.md`) | **Has it** (`ui/workspace/projects.rs`, `ui/folder_search.rs`, `loft-core/src/named_projects.rs`) | – | no |
| Header: name with a red underline, usage ring, history clock, to the side, +, × (`Pane/UI/AgentPaneHeader.swift`) | **Differs**: "project › title" with the underline, place, pull request, project actions; usage is a button in the message box; no history, + or × | medium | yes |
| A name being found shows a pen, then writes itself in | **Missing** | small | no |
| Double-click the name in the header to rename | **Missing** there (the title is text to select); the sidebar can | small | yes |
| Names: person's first, then the agent's, then the Mac's own model, then the first words | **Differs**: no on-device model; an agent can be asked for a title (`loft-core/src/titles.rs`) | small | no |
| Unsent words are kept per chat | **Has it**, also after a restart | – | no |
| Close a chat (⌘W): gone from sight, not deleted | **Has it** (`ui/store/closing.rs`), and ⇧⌘T opens the last closed one again | – | no |
| "It just goes on": switch a chat to another agent (`earlier-chat-and-memory.md`) | **Has it** (`ui/picks_up.rs`) | – | no |
| "Hand to ▸": a new chat with another agent that carries on | **Differs**: Fork ▸ with a handoff is the nearest (`ui/workspace/handoff.rs`) | small | no |

## 3. Message box

| What today's app does | Rust app now | Size | Blocks |
|---|---|---|---|
| "+" opens Files, Photos, Screenshot as tiles (`Pane/UI/AgentPaneAttachments.swift`) | **Differs**: one button that picks files; paste and drop work; no Screenshot, no Photos | small | yes |
| Up to 10 files of 50 MB each | **Differs**: 10 of 20 MB (`ui/attachments.rs`) | small | no |
| Lists go on by themselves: Return after "1." writes "2.", numbers stay right (`Pane/UI/ListContinuation.swift`) | **Missing** | small | yes |
| "/" lists what that agent's own terminal has: /new, /clear, /resume, /model, /permissions, /usage, /rename, /copy, /status, /mcp, /login… (`Pane/UI/AgentPaneAereCommands.swift`) | **Differs**: the agent's commands plus one set for all agents (/model, /diff, /verify, /inbox, /issues, /prompts, /pr, /board, /skills, /rules, /btw, /new, /fork, /context, /usage, /cost). /resume, /rename, /copy, /permissions, /login, /help and /exit are missing | medium | yes |
| Each agent's own keys for queueing and steering while it works: Return, Tab, ⌃Return, ↑, ⌥↑, Esc (`agent-queue-steer.md`) | **Differs**: one rule for all: Return queues, ⌘Return steers | medium | yes |
| Queued messages: Edit, Remove, send now (`Pane/UI/AgentPaneQueue.swift`) | **Has it**, and they can be moved up and down (`ui/items.rs`) | – | no |
| Esc stops the agent | **Differs**: ⌘. or the button; Esc doesn't | small | yes |
| ↑ in an empty box brings back a queued message, by agent | **Differs**: ↑ goes through what was sent before (`ui/recall.rs`) | small | yes |
| Edit or resend an older message | **Has it** as today: neither has a plain Edit on a sent message; Rust can fork or undo from a turn instead | – | no |
| A message that couldn't be sent: words come back, "Try again" | **Has it** in the main: Retry on the failed turn | – | no |
| Only so many agents work at once; the others wait with a line that says so (`Pane/UI/AgentPaneWaitingRow.swift`) | Has it, without the limit: it goes in today's app too. Only a coordinator starts no more than 24 threads before the person writes | medium | no |
| A typed message answers the open question (`Pane/UI/AgentQuestionParts.swift`) | **Has it** since pull request 27 | – | no |

## 4. What a chat shows

| What today's app does | Rust app now | Size | Blocks |
|---|---|---|---|
| Steps of an answer under one grey line that opens | **Has it** since pull request 27 (`aere-steps`, `ui/items.rs`) | – | no |
| While working: playful phrases ("Sharpening pencils…") with what it does in plain words beside it (`Pane/UI/AgentPaneWorkingWords.swift`) | **Differs**: plain "Working" | small | yes |
| Pictures from the web, video and audio with a player in answers, under safe rules (`chat-media.md`) | **Differs**: only pictures on the computer and those from tools; local videos; nothing from the web, on purpose (`docs` security rules, `ui/pictures.rs`). Needs a decision, not only work | medium | yes |
| Press a picture to see it large | **Has it** (`ui/image_preview.rs`) | – | no |
| Threads and pull requests named in an answer become marks with their state (`Pane/UI/AereInlineRefs.swift`) | **Missing**: only web, mail and file links (`ui/file_links.rs`) | medium | yes |
| Code boxes with colours and Copy; tables, lists | **Has it** (`ui/text.rs`) | – | no |
| File links open in the Finder or the file's app | **Differs**: open in a panel of the app (`ui/panel/viewer.rs`) | small | no |
| Long chats stay smooth (`long-chats.md`) | **Has it** by its build; not measured here | – | no |
| Permission card: the agent's choices, half a second guard, no key says yes (`Pane/UI/AgentPanePermissionCard.swift`) | **Differs**: the guard is there (`ui/just_came.rs`), but keys can answer: ⌘Return allows, ⇧⌘Return for the session, ⇧⌘⌫ denies | small | yes |
| "Always allow in this project", with a list to take it back (`agents-redesign.md`, settings ▸ Allowed) | **Missing**: once, this session or the agent's own "Always allow"; no list of what was allowed (`ui/items.rs`) | medium | yes |
| A plan to approve is shown whole and scrolls (`Pane/UI/AgentPaneApprovalPlan.swift`) | **Has it**, with room for feedback (`ui/ask.rs`) | – | no |
| Questions as stacked sheets in place of the message box: a number only marks, Return answers, Skip, "Something else", ‹ › (`Pane/UI/AgentPaneQuestionCard.swift`) | **Differs**: a form above the box; a number **answers at once**; Esc dismisses (`ui/ask.rs`) | medium | yes |
| Answered questions stay as "You answered Codex" (`Pane/UI/AgentPaneAnswersRow.swift`) | **Differs**: "Answered" and "Asked N questions" | small | no |
| Aere's own `ask_person` for every agent | **Has it** | – | no |
| What Codex's reviewer held back | Has it (`loft-core/src/thread/held.rs`) | small | no |
| History clock: the agent's own earlier chats, also from its terminal, open and go on (`m18-agent-pane.md`) | **Missing** | large | yes |
| An agent can look up earlier chats (`earlier-chat-and-memory.md`) | **Has it** (`earlier_chat`) | – | no |

## 5. Deleting, archiving, undo

| What today's app does | Rust app now | Size | Blocks |
|---|---|---|---|
| Delete a chat or thread at once, with Undo for 8 seconds; it asks only if something would be lost (`project-delete.md`) | **Differs**: always asks, "can't be undone"; no Undo (`confirm_delete` in `ui/workspace.rs`) | medium | yes |
| Delete Project…: exact numbers, keep the copies, Undo (`Projects/ProjectDeleteSheet.swift`) | **Differs**: "Remove project" asks once, no Undo | medium | yes |
| Start a New Coordinator Chat | **Missing** | small | yes |
| Resolve and reopen a thread | **Has it** | – | no |
| Undo for notes and artifacts | **Has it** (`ui/project/notes.rs`, `ui/project/artifacts.rs`) | – | no |

## 6. Projects

| What today's app does | Rust app now | Size | Blocks |
|---|---|---|---|
| New project: only a name is needed; folders are optional, no git (`Projects/ProjectSheet.swift`) | **Has it** (`ui/project/sheet.rs`, `loft-protocol/src/project_shape.rs`). A new repository, a git address and GitHub are still there, under "New thread in…" | – | no |
| Twelve stamps in six inks, or a picture (`Projects/ProjectStamps.swift`) | **Has it** (`ui/project_icon.rs`, `ui/project/icon_picker.rs`, `aere-ink`) | – | no |
| Several folders in one project (`project-spaces.md`) | **Differs**: each thread has one place with a copy of every folder, or a link to the ones it works right in (`loft-core/src/workbenches.rs`). Such a thread's changes aren't shown yet, and the app can't merge them, open a pull request or go back to before a turn: its agent can | medium | no |
| Project's header: stamp, name with ⌄ menu, double-click renames, "Needs you · n" (`Projects/ProjectPageHeader.swift`) | **Missing**: badge and name only | small | yes |
| Panel beside the coordinator: Threads \| Context (`Projects/ProjectThreadsPanel.swift`) | **Differs**: Threads, Artifacts and Context are tabs in one strip with Files, Changes, Terminal, Browser, Device (`ui/panel/mod.rs`) | medium | yes |
| Artifacts as a shelf on top of Threads, "All ›" (`Artifacts/ArtifactShelfView.swift`) | **Differs**: a tab of its own | small | yes |
| New thread card: the job, the agent, Start | **Differs**: "New Thread" opens an empty chat | medium | yes |
| A thread opens **in the panel**, beside the coordinator, with "Reply in thread…", ⤢ and ‹ (`Projects/ProjectThreadBar.swift`) | **Differs**: it takes the coordinator's place, or a pane of its own | medium | yes |
| Thread groups: Needs you, Ready for review, Working, Idle, Resolved | **Differs**: Needs you, Ready for you, Working, Idle, Done (`ui/project/threads.rs`) | small | yes |
| Filter threads by new, PR, artifact, agent | **Missing** | small | yes |
| "Show more" after six threads in a group | **Missing**: only Done is folded | small | no |
| A thread's row: status line, PR, branch, artifacts, pictures, logo, time | **Differs**: title, status, PR, logo; the agent's own status line is **in work** | medium | yes |
| Arrows, Return and ⌫ in the thread list (`Projects/ProjectThreadsKeyboard.swift`) | **Missing** | small | no |
| Words for a project without threads | **Missing**: the tab is blank | small | yes |
| Lines when agents pass notes ("Asked t3…", "t3 reported back") | **Has it**, other wording (`ui/project/cards.rs`) | small | no |
| A paper note flies between chat and thread (`Projects/ProjectNoteFlight.swift`) | **Missing** | small | no |
| Plan card for several threads (`project-lead.md`) | **In work**: the engine has it | small | yes |
| "While you were away" line (`Projects/AwaySummaryRow.swift`) | **Has it** (`ui/project/cards.rs`); wording by the Mac's own model is missing | small | no |
| Forwarded messages between projects and threads (`forwarded-messages.md`) | **Has it** | – | no |
| "Answer your other projects" switch (`Projects/ProjectAnswers.swift`) | **Missing**: prepared in the engine, no switch | small | no |
| Notes: list, form, earlier versions, delete and put back (`project-memory.md`) | **Has it** (`ui/project/notes.rs`) | – | no |
| Notes tidied in the background, Tidy Now, earlier sets, Forget Everything, Show in Finder | **Missing** | medium | no |
| Instructions and skills of a project | **In work** (Context tab) | large | yes |
| A project's own tools: server, keys, sign-in, "Try" (`project-tools.md`, `project-sign-in.md`) | **Missing**: planned after the Context tab (part 4) | large | yes |
| Marketplace: plugin tiles, icons, updates (`project-marketplace.md`) | **Missing**: same | large | yes |
| Project's settings card: General, Memory, Tools and skills, Folders, Allowed (`Projects/ProjectSettingsCard.swift`) | **Differs**: one page in Settings: name, icon, agent and model, workspace, remove (`ui/settings/projects.rs`) | medium | yes |
| Models: coordinator and threads apart, "Automatic" (`project-models.md`) | **In work** as one setting for threads; "Automatic" wasn't found | medium | yes |
| Mute a project's notifications | **Missing** | small | no |
| Thread safety: warnings about the same file, "Changed the real folder", a check before merging, Bring In…, Ask t3 to Fix Conflicts (`thread-safety.md`) | **Differs**: "Merge into <base>" with a conflict check; the warnings and "ask to fix" are missing | medium | no |
| Copies left over, and what they take (settings) | **Has it** (`ui/settings/worktrees.rs`) | – | no |

## 7. Artifacts

The owner wants this feature reworked to be like Claude's artifacts, in both apps. So build the rest from the new mockup, not from this list.

| What today's app does | Rust app now | Size | Blocks |
|---|---|---|---|
| Agents make and change artifacts, with versions; card in the chat; comments, sent to the chat (`artifacts.md`) | **Has it** (`ui/project/artifact.rs`, `ui/project/comments.rs`) | – | no |
| Rename, copy, save as, delete with Undo | **Has it** | – | no |
| Page width: Fit, Desktop, Tablet, Phone | **Missing** | small | yes |
| Page Errors, Copy Errors, Show in Finder, Open in Tab | **Missing** | small | no |
| Filter by kind and maker, search, sizes (`Artifacts/ArtifactGridView.swift`) | **Missing** | small | yes |
| Library ▸ Artifacts: those of all projects and chats | **Missing**: an artifact of a chat outside projects is only on its card in the chat | medium | yes |
| Shown as a live web page | **Differs**: streamed as pictures from the daemon's Chrome, so selecting and scrolling may feel different | large | no |

## 8. Agents, settings, first start

| What today's app does | Rust app now | Size | Blocks |
|---|---|---|---|
| Claude Code, Codex, Antigravity, Copilot, OpenCode, in this order | **Has it**, plus Kiro and own ACP agents | – | no |
| Aere installs and signs in every one of them | **Differs**: not Antigravity (`loft-core/src/agent_setup.rs`, `loft-core/src/sign_in.rs`) | medium | yes |
| One plain page: each agent with status, plan, Sign out, Check again (`m18-agent-settings.md`) | **Differs**: a page per agent with model, effort, mode, program, arguments, environment (`ui/settings/agents.rs`) | medium | yes |
| Your own keys: OpenRouter, Anthropic, OpenAI, Gemini, Ollama, LM Studio, other; each is checked | **Missing**: only environment variables per agent | medium | yes |
| OpenCode's accounts listed and signed out | **Missing** | small | no |
| "Tools & skills" of each agent: servers, sign in, remove | **Differs**: a list to look at (`ui/context_inspector.rs`) | medium | no |
| "New chats start in": one mode for all agents | **Differs**: per agent | small | yes |
| Sites and apps agents may use: list, take back, log, strict mode (`m18-agent-safety.md`) | **Differs**: asked per chat, no list (`loft-core/src/sites.rs`); much of it is for the browser only | medium | no |
| Usage: ring in the header, card with context, plan limits, tokens, cost (`inkwell.md`) | **Differs**: button in the message box, card (`ui/usage_card.rs`), limits also in Settings ▸ Usage | small | yes |
| What pays for a chat | Has it (`ui/pay.rs`) | small | no |
| Agents are kept up to date | **Has it** (`loft-core/src/agent_updates.rs`) | – | no |
| First start for agents (`onboarding.md`) | **Differs**: "Which agents are yours?" (`ui/first_start.rs`), fits an app without a browser | small | no |
| The app calls itself Aere everywhere | **Differs**: "Agentloft" still in the menu, About, page title and some settings (`ui/workspace.rs`, `ui/settings.rs`, `ui/attention.rs`) | small | yes |
| Report a Bug, Tips, Learn Aere | **Missing** | medium | no |

## 9. Notifications, background, machines

| What today's app does | Rust app now | Size | Blocks |
|---|---|---|---|
| Notification when a chat needs the person or is done; a press opens that chat; it goes when answered (`notifications.md`) | **Differs**: on the Mac and in a browser tab only; on Linux and Windows nothing happens (`ui/attention.rs`). No code was found that opens the chat on a press | medium | yes |
| Unread marks stay after a restart | **Has it**: the engine keeps them (`loft-store`, table `marks`), the same for every window. A window that is put away still counts as seen | – | no |
| Closing the app: agents go on, a mark in the menu bar, "Quit and Stop Agents", "Your agents are done" | **Differs**: they always go on; nothing shows it and nothing stops them all | medium | no |
| Keep the computer awake while agents work | **Missing** | small | no |
| Pair machines with six digits, also over Tailscale (`your-machines.md`) | **Has it** (`ui/settings/machines.rs`) | – | no |
| New project or chat on another machine ("Where") | **Has it** (`ui/project/sheet.rs` with `ui/workspace/machines/make.rs`: where it lives, a folder of that machine's; a new chat begins with its first message) | – | no |
| "localhost" in a chat of another machine opens that machine's site, "localhost:3000 on Mac mini" (`your-machines.md`, `Remote/Client/RemotePages.swift`) | **Missing**: such a link opens this computer's own address | medium | no |
| An agent there may use a tab of this computer's browser, with its own questions (`your-machines.md`, `Remote/Client/RemoteGuests.swift`) | **Missing** | large | no |
| Cue, "Playful" (`cue-mascot.md`) | **Has it** (`aere-cue`), only in fewer places | – | no |

## In the Rust app, not in today's

These came with agentloft unless it says otherwise. For exactly the same app the owner may want them hidden, or kept on purpose.

**Seen without looking for them**, so they change the first impression:

- Panel tabs Files, Changes (stage, discard, commit, review comments, checks), Terminal, Browser, Device.
- Sidebar: "Needs you" list, pinned projects and threads, selecting several rows, nested forks.
- Under each answer: changed files, Copy, Fork, Retry, Undo changes; ticks beside the chat for its turns.
- Worktree and base branch pickers for a new chat; Merge into, Create PR, clean up; pull request page with checks.
- Suggested next message in the box; low-usage card; details card with the thread's place and editors.
- A microphone for dictation in the box. Today's app has Cue's voice only as an experiment.

**Behind a command, key or setting:**

- Side chat (`/btw`), needs-you inbox, Kanban board, prompt library, start from a GitHub issue, context inspector.
- Automations (runs at set times), project actions and checks.
- Panes side by side, several windows, a window on another computer over SSH, the web client with its pairing.
- Devices: iPhone simulators, Android emulators and phones, also in 3D and floating.
- Viewers with notes for PDF, Word, sheets and slides.
- Themes, accent, fonts, density; usage page over time; delete archived chats after some days.
- Go on when the plan's limit resets; make the chat shorter when idle; agents can ask for a secret.
- Quote a selection, find in chat (⌘F), earlier messages with ↑, @ for files and threads.
- Kiro and own ACP agents.

## Not sure

- **Look and movement:** nothing was run. Sizes, colours, spacing and motion need the two apps side by side.
- **Queue:** whether today's rule "one per turn" or "all together" after a turn matches wasn't followed to the end.
- **Codex's questions** reach the Rust app (`loft-harness-codex/src/translate.rs`); whether those that come later, while it goes on working, behave as today wasn't checked.
- **Deleting a chat:** whether the agent's own copy goes too, as today, wasn't found in the Rust code.
- **Find in a chat** and folding of long messages weren't found in today's docs or code; they are listed as extras.
- **A folder dropped on the sidebar** makes a project, or goes to the one that has it, as today (`ui/workspace/projects.rs`). Dragging one from a real file manager wasn't tried.
- **Coordinator's "Automatic" model** and **the away line's wording** are judged from the code's names, not from trying them.
- **Notifications on a Mac:** the missing "press opens the chat" is a "not found" in `ui/attention.rs`, not a test.
