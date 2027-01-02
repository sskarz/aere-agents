# Today's Aere Agents and the Rust app, side by side

What the agents part of today's Mac app (Aere Browser, `aere-browser` at `0a683151`) does, and what the Rust app does instead.

- **Rust code read:** pull request 27 at `77298e8`.
- **How:** by reading the code and docs of both. Nothing was built, run or seen on a screen, so looks, distances and movement are not judged here. "Has it" means that the code is there, not that it was tried.
- **Left out:** browser-only features, the iPhone apps, the keyboard.
- **In work** = being built by others now.
- **Size:** small = up to a day's piece, medium = a pull request of its own, large = several. These are guesses from the code.
- **Blocks** = would someone comparing the two by hand run into it at once, so that comparing before it is done makes little sense?
- **Paths:** today's are under `Aere Browser/Agents/` or `docs/features/`; Rust's are under `crates/`, and `ui/` stands for `crates/loft-ui/src/`.

| | Rows | Block the comparison |
|---|---|---|
| Has it | 149 | 0 |
| Differs | 14 | 0 |
| Missing | 0 | 0 |
| In work | 0 | 0 |
| Partly built | 1 | 0 |
| None, on purpose | 1 | 0 |
| **All** | **165** | **0** |

**Whoever finishes a row changes it here in the same pull request**: "Has it", and no in the last column. Which piece a row belongs to is in [`pieces.md`](pieces.md), 22 to 33.

## 1. Window, sidebar, getting around

| What today's app does | Rust app now | Size | Blocks |
|---|---|---|---|
| Agents are one side of the browser's sidebar, "Tabs \| Agents", ⌘J (`agents-redesign.md`) | **Differs** by nature: a window of its own with only the agents' side; ⌘J opens the side panel (`ui/workspace/sidebar.rs`) | small | no |
| The window: dotted paper, the page as a sheet with a pen line and a checkered shadow, its own three buttons on a Mac (`BrowserShell/TrafficLightsView.swift`) | **Has it** (`ui/workspace/frame.rs`, `ui/window_buttons.rs`, `aere-ink`), in every theme; on Windows and Linux with the system's buttons. The large titles aren't in a rounded typeface, the person's own messages don't take the project's colour, and what stands in an empty message box is a little darker | small | no |
| "+ New chat", ⌘N: a chat outside projects (`Projects/AgentsSideRows.swift`) | **Has it** (`ui/workspace/sidebar.rs`). ⌥⌘N, which today's app has no use for, starts a thread in the project that shows | – | no |
| Projects list: stamp, name, red count of what needs the person, ··· menu (`Projects/ProjectSectionView.swift`) | **Has it** (`ui/workspace/side_lists.rs`, `side_menus.rs`): what the menu still lacks belongs to other rows (coordinator, archive). Pinning is under "More" | – | no |
| "Archived" projects with their count under the list, archive and bring back | **Has it** (`ui/workspace/projects.rs`, `ui/workspace/side_lists.rs`) | – | no |
| Chats list: agent's logo, title, how long ago, last used first, all of them | **Has it** (`ui/workspace/side_lists.rs`). A chat with something new isn't marked in the list, as today | – | no |
| Every connected machine has its heading, with its projects and chats, fold, "Show 12 more", "asleep" (`your-machines.md`, `Projects/MachineRows.swift`) | **Has it** (`ui/workspace/machines/rows.rs`; the page of a project or chat there, with its question cards, is `page.rs`, `transcript.rs` and `ask.rs` beside it) | – | no |
| Right-click on a chat: Open, Rename…, Close, Show Files in Finder, Delete | **Has it** (`ui/workspace/side_menus.rs`): agentloft's own entries are under "More". "Show Files" outside a Mac | – | no |
| Double-click a row to rename it | **Has it** (`start_rename`) | – | no |
| Cue in the sidebar shows at work, needs you, done; hover shows more (`cue-mascot.md`) | **Has it** (`ui/workspace/cue_button.rs`, `aere-cue/src/peek.rs`), at the foot of the sidebar. His hello when a pane opens is left out: here it is always open | – | no |
| Search Threads ⌥⌘F in a project: title, report, task, agent, PR, branch, artifacts (`Projects/ProjectThreadsPanel.swift`) | **Has it** (`ui/project/search.rs`, `ui/project/list.rs`) | – | no |
| Command Bar: open a project or an artifact, New Project, "@claude …" starts a task (`agents-redesign.md`) | **Differs**: ⌘T or ⌘K; New chat, New project… and Settings first, then the chats; a project by its name opens, "delete project" deletes one (`ui/palette.rs`, `ui/palette/projects.rs`). No artifacts, no "@agent …". agentloft's tools are in it only with "Show all tools" | small | no |
| Shortcuts: ⌘W close chat, ⌥⌘P project panel, ⌥⌘F search threads, Esc or ⌘[ back | **Has it** (`ui/keymap.rs`, `ui/workspace/leaving.rs`). No keys are given twice | – | no |
| Shortcuts can be changed in settings: ⌫ removes one, taken keys ask Swap or Keep Current, macOS's own are refused, Undo | **Has it** (`ui/settings/shortcuts.rs`, `ui/keymap.rs`). Return on a shortcut records new keys there, ⌫ removes them | – | no |
| Go to Sidebar (⌃⌘S): arrows, Return renames, ⌫ deletes, ⌘↓ or Space opens, Esc goes back | **Has it** (`ui/workspace/sidebar_keys.rs`); ⌃⌥S outside a Mac | – | no |
| ⌘+, ⌘− and ⌘0 scale every chat, 75 to 200 % (`docs/features/zoom.md`) | **Has it** (`ui/chat_zoom.rs`, `[ui] chat_zoom`). Buttons in a chat's rows grow along; the cards that stand in for the message box don't | – | no |
| Context tab by the keyboard: arrows, Return renames a note and opens the rest, ⌘↓ opens, ⌫ removes, ↓ and Esc in its search | **Has it** (`ui/project/context_keys.rs`) | – | no |
| VoiceOver reads and answers a whole chat; Tab, Return and Space reach everything | **Has it** (`ui/reader.rs`), looked at on a Mac without VoiceOver's voice; what is left is under piece 51 | – | no |

## 2. New chat and the chat's header

| What today's app does | Rust app now | Size | Blocks |
|---|---|---|---|
| New chat page: "What should we work on?", wide box in the middle (`Pane/UI/AgentPaneNewChat.swift`) | **Has it** (`hero` in `ui/workspace/new_chat.rs`, `composer_placeholder` in `ui/workspace.rs`) | – | no |
| "Recent": the last five chats with their state, under the box | **Has it** (`ui/workspace/new_chat.rs`) | – | no |
| Four plain chips in the box: agent, model, permissions, thinking; they shorten when narrow (`agent-experience-page.md`) | **Has it** (`choices` in `ui/workspace/new_chat.rs`, lists and widths in `ui/model_picker.rs`). Where a project's models are set is called "Project Settings ▸ Models" here, "Context ▸ Models" there | – | no |
| Permission names and their one-line explanations (`Pane/UI/AgentPanePermissions.swift`) | **Has it** (`mode_label` in `ui/workspace.rs`, `mode_line` in `ui/model_picker.rs`); an agent's own names go first | – | no |
| A chat's folders, behind the box's + and nowhere under it: any folder at any time, recent ones, search for folders, Own copy or Your files, Show in Finder, Add to the project, New Chat in Another Folder, Remove | **Has it** since piece 47 (`ui/workspace/add_menu.rs`, `ui/folder_search.rs`, `loft-core/src/chat_folders.rs`) | – | no |
| Header: name with a red underline, usage ring, history clock, to the side, +, × (`Pane/UI/AgentPaneHeader.swift`) | **Has it** (`ui/workspace/header.rs`), with place, pull request and actions for a project's threads. | – | no |
| A name being found shows a pen, then writes itself in | **Has it** (`ui/workspace/header.rs`), where agents are asked for titles | – | no |
| Double-click the name in the header to rename | **Has it** (`rename_in` in `ui/workspace/header.rs`) | – | no |
| Names: person's first, then the agent's, then the Mac's own model, then the first words | **Differs**: no on-device model; an agent can be asked for a title (`loft-core/src/titles.rs`) | small | no |
| Unsent words are kept per chat | **Has it**, also after a restart | – | no |
| Close a chat (⌘W): gone from sight, not deleted | **Has it** (`ui/store/closing.rs`), and ⇧⌘T opens the last closed one again | – | no |
| "It just goes on": switch a chat to another agent (`earlier-chat-and-memory.md`), also while one works | **Has it** (`ui/picks_up.rs`, `loft-core/src/thread/takes_over.rs`) | – | no |
| A chat its agent has lost goes on in a new session that knows what was said (`Pane/UI/AgentPaneChat.swift`) | **Has it** for every agent (`loft-core/src/thread/lost_chat.rs`) | – | no |
| "Hand to ▸": a new chat with another agent that carries on | **Differs**: Fork ▸ with a handoff is the nearest (`ui/workspace/handoff.rs`) | small | no |

## 3. Message box

| What today's app does | Rust app now | Size | Blocks |
|---|---|---|---|
| "+" opens Files, Images, Folder and Screenshot as tiles (`Pane/UI/AgentPaneAttachments.swift`) | **Has it** since pieces 27 and 47: Files, Images and Folder (`ui/workspace/add_menu.rs`, `ui/attachments.rs`). Screenshot there is one of the browser's page, which this app hasn't; its Browser tab sends one to the box itself | – | no |
| Up to 10 files of 50 MB each | **Has it**: 10, each up to 50 MB; what is handed over from a browser or another computer goes up to 20 MB (`ui/attachments.rs`) | – | no |
| Lists go on by themselves: Return after "1." writes "2.", numbers stay right (`Pane/UI/ListContinuation.swift`) | **Has it** since piece 27 (`aere-box/src/lists.rs`); `Shift+Enter` newline now wired uniformly in the main, remote, new-thread, and `/btw` composers | – | no |
| "/" lists what that agent's own terminal has: /new, /clear, /resume, /model, /permissions, /usage, /rename, /copy, /status, /mcp, /login… (`Pane/UI/AgentPaneAereCommands.swift`) | **Has it** since piece 27: each agent's own (`aere-box/src/commands.rs`, `ui/workspace/slash.rs`) | – | no |
| Each agent's own keys for queueing and steering while it works: Return, Tab, ⌃Return, ↑, ⌥↑, Esc (`agent-queue-steer.md`) | **Has it** since piece 27 (`aere-box/src/queue.rs`, `ui/workspace/message_box.rs`) | – | no |
| Queued messages: Edit, Remove, send now (`Pane/UI/AgentPaneQueue.swift`) | **Has it**, and they can be moved up and down (`ui/items.rs`) | – | no |
| Esc stops the agent | **Has it** since piece 27, by each agent's own rule (`aere-box/src/queue.rs`) | – | no |
| ↑ in an empty box brings back a queued message, by agent | **Has it** since piece 27 (`ui/workspace/message_box.rs`) | – | no |
| Edit or resend an older message | **Has it** as today: neither has a plain Edit on a sent message; Rust can fork or undo from a turn instead | – | no |
| A message that couldn't be sent: words come back, "Try again"; signed out: "Open Settings ▸ AI Agents" | **Has it** in the main: the message stays where it is, with the way out under it (`ui/items.rs`) | – | no |
| Only so many agents work at once; the others wait with a line that says so (`Pane/UI/AgentPaneWaitingRow.swift`) | **Has it as today's app does since PR 461** (`loft-core/src/turns.rs`): no limit on their number; while the computer is short on memory turns go one at a time, and the chat says "Waiting for memory to free up" | – | no |
| The empty box says what a message does now: "Starting Codex…", "Your message starts as soon as memory frees up…", "Ask Codex… it picks up where it left off" (`Pane/UI/AgentPaneController.swift`) | **Has it** (`placeholder` in `ui/workspace/message_box.rs`). That an agent rests goes by the usual ten minutes, not by what the engine did. "Start a new chat to try again" isn't needed: a chat that failed always takes the next message | – | no |
| A typed message answers the open question (`Pane/UI/AgentQuestionParts.swift`) | **Has it** since pull request 27 | – | no |
| The caret in a text field blinks for as long as it has the keys | **Differs** on purpose: it stands still 10 seconds after the last key, since each blink draws the window (`ui/theme.rs`) | small | no |

## 4. What a chat shows

| What today's app does | Rust app now | Size | Blocks |
|---|---|---|---|
| Your own messages stand as they were typed; a long one shows its first lines and "Show 12 more lines" (`Pane/UI/AgentPaneTranscript.swift`) | **Has it** (`folded` in `ui/items.rs`) | – | no |
| Steps of an answer under one grey line that opens | **Has it** since pull request 27 (`aere-steps`, `ui/items.rs`) | – | no |
| While working: playful phrases ("Sharpening pencils…") with what it does in plain words beside it (`Pane/UI/AgentPaneWorkingWords.swift`) | **Has it** since piece 28 (`crates/aere-steps/src/playful.rs`) | – | no |
| Pictures from the web, video and audio with a player in answers, under safe rules (`chat-media.md`) | **Has it** since piece 28, by the same rules (`ui/media.rs`, `loft-core/src/chat_media.rs`, `docs/network.md`). Left: a video or sound from the web opens in the browser instead of playing in the chat; one on the computer plays in the chat on a Mac only; HEIC and AVIF aren't drawn; pictures an ACP agent sends as such, not named in its words, aren't shown | small | no |
| Press a picture to see it large | **Has it** (`ui/image_preview.rs`) | – | no |
| Threads and pull requests named in an answer become marks with their state (`Pane/UI/AereInlineRefs.swift`) | **Has it** since piece 28 (`ui/named.rs`, `loft-core/src/named_pulls.rs`), and known scoped artifacts (`[Title](artifact:a23)`, `#a23`, bare `a23`) open the artifact viewer while skipping code and URLs; sent thread mentions use inline soft-tinted chips (`a23` Option A) | – | no |
| Code boxes with colours and Copy; tables, lists | **Has it** (`ui/text.rs`) | – | no |
| File links open in the Finder or the file's app | **Differs**: open in a panel of the app (`ui/panel/viewer.rs`) | small | no |
| Long chats stay smooth (`long-chats.md`) | **Has it** by its build; not measured here | – | no |
| Permission card: the agent's choices, half a second guard, no key says yes (`Pane/UI/AgentPanePermissionCard.swift`) | **Has it** since piece 28 (`ui/ask/permission.rs`), a numbered row for each answer since piece 48: no key allows; complete escaped payload disclosure with supplemental pretty JSON for native objects/arrays and Allow withheld when incomplete (held-back steps remain verbatim) | – | no |
| "Always allow in this project", with a list to take it back (`agents-redesign.md`, settings ▸ Allowed) | **Has it** since piece 28, extended for equal coordinator/thread standing rules and safe Aere project tools (`loft-core/src/allowed_here.rs`, `ui/project/allowed.rs`) | – | no |
| A plan to approve is shown whole and scrolls (`Pane/UI/AgentPaneApprovalPlan.swift`) | **Has it**, with room for feedback (`ui/ask.rs`) | – | no |
| Questions as stacked sheets in place of the message box: a number only marks, Return answers, Skip, "Something else", ‹ › (`Pane/UI/AgentPaneQuestionCard.swift`) | **Has it** since piece 28 (`ui/ask/sheet.rs`) | – | no |
| Answered questions stay as "You answered Codex" (`Pane/UI/AgentPaneAnswersRow.swift`) | **Has it** since piece 28 (`ui/ask/answered.rs`) | – | no |
| Aere's own `ask_person` for every agent | **Has it** | – | no |
| What Codex's reviewer held back | Has it (`loft-core/src/thread/held.rs`) | small | no |
| History clock: the agent's own earlier chats, also from its terminal, open and go on (`m18-agent-pane.md`) | **Has it** (`ui/earlier_chats.rs`, `core/src/earlier_chats.rs`), and typing searches them. Delete also has the agent delete its own copy, as today. Deleting one that is a chat here asks first, as everywhere in the app | – | no |
| An agent can look up earlier chats (`earlier-chat-and-memory.md`) | **Has it** (`earlier_chat`) | – | no |

## 5. Deleting, archiving, undo

| What today's app does | Rust app now | Size | Blocks |
|---|---|---|---|
| Delete a chat or thread at once, with Undo for 8 seconds; it asks only if something would be lost (`project-delete.md`) | **Has it** (`loft-core/src/deleting.rs`, `ui/workspace/deleting.rs`), also for several picked rows. It also names the files in a chat's own folder, which today's app deletes without a word. The Undo button has no flourish of its own | – | no |
| Delete Project…: exact numbers, keep the copies, Undo (`Projects/ProjectDeleteSheet.swift`) | **Has it** (`ui/workspace/deleting.rs`); it also counts automations, which today's app doesn't have | – | no |
| Start a New Coordinator Chat | **Has it** (the project's menu) | – | no |
| Resolve and reopen a thread | **Has it** | – | no |
| Undo for notes and artifacts | **Has it** (`ui/project/notes.rs`, `ui/project/artifacts.rs`) | – | no |

## 6. Projects

| What today's app does | Rust app now | Size | Blocks |
|---|---|---|---|
| A Mac without Apple's developer tools: Homebrew's git, else "Get Apple's Developer Tools…" in the folder picker (`Pane/Chats/AgentWorktrees.swift`) | **Has it** (`loft-git/src/program.rs`, `ui/workspace/add_menu.rs`); not tried on such a Mac | – | no |
| New project: only a name is needed; folders are optional, no git (`Projects/ProjectSheet.swift`) | **Has it** (`ui/project/sheet.rs`, `loft-protocol/src/project_shape.rs`). A new repository, a git address and GitHub are still there, under "New thread in…" | – | no |
| Twelve stamps in six inks, or a picture (`Projects/ProjectStamps.swift`) | **Has it** (`ui/project_icon.rs`, `ui/project/icon_picker.rs`, `aere-ink`) | – | no |
| Several folders in one project (`project-spaces.md`) | **Differs**: each thread has one place with a copy of every folder, or a link to the ones it works right in (`loft-core/src/workbenches.rs`). Such a thread's changes aren't shown yet, and the app can't merge them, open a pull request or go back to before a turn: its agent can | medium | no |
| Project's header: stamp, name with ⌄ menu, double-click renames, "Needs you · n" (`Projects/ProjectPageHeader.swift`) | **Has it** (`ui/project/header.rs`). Starting a new coordinator chat, muting and archiving join its menu with the pieces that bring them | – | no |
| Panel beside the coordinator: Threads \| Context (`Projects/ProjectThreadsPanel.swift`) | **Has it** (`ui/panel/mod.rs`, `ui/workspace/sides.rs`). Files, Changes, Terminal, Browser and Device open from a right-click on its +. In a narrow window it lies over the chat, gets narrower if need be, and the message box makes room for it (`ui/workspace/project_hero.rs`), where today's stays half covered. Where there is little room, each has half | – | no |
| A project nobody has written to yet: the words and Cue over the box, under it where its threads work and "Change in Context" | **Has it** (`ui/workspace/project_hero.rs`) | – | no |
| Artifacts as a shelf on top of Threads, "All ›" (`Artifacts/ArtifactShelfView.swift`) | **Has it** (`ui/project/shelf.rs`) | – | no |
| New thread card: the job, the agent, Start | **Has it** (`ui/project/new_thread.rs`) | – | no |
| A thread opens **in the panel**, beside the coordinator, with "Reply in thread…", the usage ring, ⤢ and ‹ (`Projects/ProjectThreadBar.swift`) | **Has it** (`ui/project/thread_panel.rs`) | – | no |
| Thread groups: Needs you, Ready for review, Working, Idle, Resolved | **Has it** (`ui/project/list.rs`) | – | no |
| Filter threads by new, PR, artifact, agent | **Has it** (`ui/project/threads.rs`) | – | no |
| "Show more" after six threads in a group | **Has it** (`ui/project/list.rs`) | – | no |
| A thread's row: status line, PR, branch, artifacts, pictures, logo, time | **Has it** (`ui/project/thread_row.rs`) | – | no |
| Arrows, Return and ⌫ in the thread list (`Projects/ProjectThreadsKeyboard.swift`) | **Has it** (`ui/project/threads.rs`) | – | no |
| Words for a project without threads | **Has it** (`ui/project/thread_row.rs`) | – | no |
| Lines when agents pass notes ("Asked t3…", "t3 reported back") | **Has it** (`ui/project/passing.rs`). **Differs**: a new line fades in; the steps of an unfolded turn beside it keep a line of their own | small | no |
| A paper note flies between chat and thread (`Projects/ProjectNoteFlight.swift`) | **Has it** (`ui/project/note_flight.rs`, `ui/project/passing.rs`): a brief arc with a dotted ink trail when a note is handed to a thread or a report comes back; skipped under Reduce Motion, and no frame is drawn once it ends | – | no |
| Plan card for several threads (`project-lead.md`) | Has it (`ui/project/plan.rs`) | small | no |
| "While you were away" line (`Projects/AwaySummaryRow.swift`) | **Has it** as a compact folded catch-up pill (`a7` Option B) expanding into clickable thread bullets (`ui/project/passing.rs`); wording by the Mac's own model is missing | small | no |
| Forwarded messages between projects and threads (`forwarded-messages.md`) | **Has it** | – | no |
| Agents write to another project's coordinator, and the "Wrote to Website: …" line (`project-to-project.md`) | **Has it** (`ui/project/passing.rs`). **Differs**: a first message goes only to a coordinator that may do no more than the writer | – | no |
| "… couldn't start, so the message to it wasn't sent." in the chat that wrote | **Has it** (`say_unsent` in `loft-core/src/thread.rs`). **Differs**: a project's own chat isn't marked as unseen for it, as it never is here. A message to a free chat whose program can't be run at all is refused at once instead, to the agent that wrote; one in line there is tried again for about 73 minutes first | – | no |
| "Answer your other projects" switch (`Projects/ProjectAnswers.swift`) | **Has it** (`ui/settings/agents.rs`), and Codex's chat says once that there is one (`crates/loft-core/src/device_settings.rs`) | – | no |
| Notes: list, form, earlier versions, delete and put back (`project-memory.md`) | **Has it** (`ui/project/notes.rs`) | – | no |
| Notes tidied in the background, Tidy Now, earlier sets, Forget Everything, Show in Finder | **Differs**: Forget Everything is there, in the project's settings (`ui/settings/project_memory.rs`); nothing tidies them yet, so there are no earlier sets, and no Show in Finder | medium | no |
| Instructions and skills of a project | Has it (`ui/project/given.rs`) | large | no |
| A project's own tools: server, keys, sign-in, "Try" (`project-tools.md`, `project-sign-in.md`) | **Has it** (`ui/project/given.rs`): in the Context tab and the project's settings; tried on Linux (piece 32) | – | no |
| Marketplace: plugin tiles, icons, updates (`project-marketplace.md`) | **Has it** (`ui/project/market.rs`, `plugin_card.rs`, `plugins.rs`): in the Context tab and the project's settings; tried on Linux (piece 32) | – | no |
| Project's settings card: General, Memory, Tools and skills, Folders, Allowed (`Projects/ProjectSettingsCard.swift`) | **Has it** (`ui/settings/project_card.rs`, `ui/project/folders.rs`). Beside "Made …" the artifacts are counted, their size isn't said | – | no |
| Models: coordinator and threads apart, "Automatic" (`project-models.md`) | Has it (`ui/settings/project_models.rs`) | medium | no |
| A note's menu: Open, Put Back an Earlier Version, Show in Finder, Rename…, Delete (`Projects/Memory/ProjectMemoryViews.swift`) | **Has it**, by the right button, Return or F2 (Rename) and the menu key. The index has no row of its own, so no menu | small | no |
| The agents' own tools, turned off for one project (`project-tools.md`) | **Has it**: Claude Code, Codex, OpenCode. Antigravity can't leave one out, which is said | medium | no |
| Move Here and Move Back: an agent's own tool becomes the project's, and goes back (`project-tools.md`) | **Has it**, with Undo | medium | no |
| A plugin's card in the marketplace's place, with Back | **Has it** | small | no |
| A mode for each folder of a project, "Own copy per thread" or "Work right in it", in its settings (`Projects/ProjectContextView.swift`) | **Has it** (piece 31) | small | no |
| "Locate…" for a folder that is gone | **Has it** (piece 31) | small | no |
| Mute a project's notifications | **Has it** (`ui/settings/project_card.rs`, `loft-core/src/projects.rs`), also from the phone | – | no |
| Thread safety: warnings about the same file, "Changed the real folder", a check before merging, Bring In…, Ask t3 to Fix Conflicts (`thread-safety.md`) | **Has it** (`ui/workspace/thread_safety.rs`, `ui/project/threads.rs`, `ui/project/thread_row.rs`, `ui/workspace/bring_in.rs`): same-file overlap and real-folder warnings on rows, a read-only merge check before Bring In…, and "Ask tN to Fix Conflicts" that reopens the thread and puts the fix request in its box; conflicts between two thread branches aren't checked (the engine checks each branch against its base) | – | no |
| Copies left over, and what they take (settings) | **Has it** (`ui/settings/worktrees.rs`) | – | no |

## 7. Artifacts

The owner had this feature reworked to be like Claude's artifacts, in both apps. That comes in four steps (piece 33): what is in this list, designs, documents one writes in, slides.

| What today's app does | Rust app now | Size | Blocks |
|---|---|---|---|
| Agents make and change artifacts, with versions; card in the chat with its picture, also while one is made and when it couldn't be saved; comments, sent to the chat (`artifacts.md`) | **Has it** (`ui/project/made.rs`, `artifact.rs`, `comments.rs`) | – | no |
| Rename, duplicate, copy, save as, delete with Undo | **Has it** (`ui/project/artifact.rs`, `made.rs`). What a page said went wrong is in its menu for the latest version alone | – | no |
| Page width: Fit, Desktop, Tablet, Phone | **Has it** (`ui/project/artifact.rs`, `ui/panel/page.rs`) | – | no |
| Page Errors, Copy Errors, Show in Finder, Open in Tab | **Has it**. **Differs**: this app has no tabs, so one opens as the window's whole page, with a way back. Show in Finder shows a copy, since the engine keeps them in one file | – | no |
| Filter by kind and maker, search, sizes (`Artifacts/ArtifactGridView.swift`) | **Has it** (`ui/project/artifacts.rs`) | – | no |
| Library ▸ Artifacts: those of all projects and chats | **Has it**: Artifacts in the sidebar and the command bar, each project's under its name (`ui/project/library.rs`) | – | no |
| Reply-to-message quote bar (`a6` Option A) and sent-reply ink tether (`a9` Option A) (`AgentMessageReply.swift`) | **Has it** (`ui/reply.rs`, `ui/workspace.rs`, `ui/items.rs`, `loft-protocol`, `loft-core`, `aere-ink`): docked clearable composer quote bar (Escape dismisses), typed `MessageFrom::Reply` provenance carrying persisted target item id, structured `Replying to <speaker>:\n> …` sent strictly in prompt context, curved ink tether with exact-id click-to-jump + highlight and muted dashed trimmed state, LF/CRLF-safe header stripping gated on provenance, and code-span-preserving Markdown excerpts | – | no |
| Resolved permission history whisper fold line (`a8` Option A) (`PermissionHistory.swift`) | **Has it** (`ui/project/perm_history.rs`, `ui/store.rs`, `ui/items.rs`): consecutive explicitly allowed/cancelled resolved permissions collapse into a quiet 1-line whisper fold row expanding into an unclipped audit trail with resolution spoken on every row; denied, unknown, and pending cards stay individually visible and untouched | – | no |
| Designs: frames on a canvas that the person changes by hand, dials, Play, comments with the agent's answers, what is picked goes with the next message, PNG, PDF, folder and ZIP (`designs.md`) | **Has it** (`ui/project/design.rs`, `loft-core/src/design_canvas.rs`, `aere-artifacts/src/design.rs`, `assets/canvas/*`), including unified `Interact`/`Edit`/`Comment` mode switcher (default `Interact` in opaque-origin `sandbox="allow-scripts"` offline-CSP iframes), `design.json` `pages` tab bar with tab-0 fallback for legacy/out-of-cap boards, tab-scoped fit, `add_on` placement, and live reload tab publishing. **Differs**: a version from before takes no comments, and beside one that has the whole window there is no chat to pick for | small | no |
| Designs on the iPhone, changed and commented on there too (`RemoteHostArtifacts.swift`) | **Has it** (`crates/aere-door/src/artifacts.rs`, `loft-core/src/project_designs.rs`, `device_shelf.rs`): changes merged with what is there, comments added, sent and resolved; not tried with a real iPhone | – | no |
| Documents one writes in, right on the page; what is picked goes with the next message; joined with what an agent does (`designs.md`, "Docs") | **Has it** (`ui/project/design.rs`, `loft-core/src/design_canvas.rs`, `aere-artifacts/src/render.rs`), and on the iPhone they are typed in and asked about too | – | no |
| Slides: on the canvas with a strip of all of them, shown on the whole screen, as PowerPoint with its words as text, as PDF and pictures (`designs.md`, "Slides") | **Has it** (`ui/project/present.rs`, `aere-artifacts/src/slides_file.rs`). **Differs**: only on a Mac does the screen stay on by itself while they are shown, and on the iPhone they are changed and commented on too | small | no |
| Shown as a live web page | **Differs**: streamed as pictures from the daemon's Chrome, so selecting and scrolling may feel different | large | no |

## 8. Agents, settings, first start

| What today's app does | Rust app now | Size | Blocks |
|---|---|---|---|
| Claude Code, Codex, Antigravity, Copilot, OpenCode, in this order | **Has it**, plus Kiro and own ACP agents | – | no |
| Aere installs and signs in every one of them | **Has it** (`loft-core/src/agent_setup.rs`, `loft-core/src/sign_in.rs`) | – | no |
| Settings: a window with a sidebar in groups, today's drawings, a search that opens a setting and lights it up, Back, headings over boxes (`docs/features/settings-tabs.md`) | **Has it** (`ui/settings/sidebar.rs`, `find.rs`, `look.rs`), its size and page only until the app quits | – | no |
| Pages of Settings that are about the browser: Tabs & Spaces, Search, Privacy & Security, Passwords & Addresses, Media & Downloads, Websites & Extensions, On-Device AI, Sync; in General: import, profiles, backups, the default browser; in Appearance: the sidebar | None, on purpose: there is no browser here | – | no |
| The moving picture on top of a page of Settings, with steps beside it (`Settings/Pictures`) | **Differs**: a compact header with the page's drawing and a steps cue (`ui/settings/header.rs`); no moving picture | small | no |
| Appearance ▸ Motion | **Has it** (`ui/settings/appearance.rs`, `ui/theme.rs`, `loft-config`): Reduce motion, with the system's own | – | no |
| Settings ▸ About & Updates: Check for Updates, updates by themselves, reports of problems | **Has it** (`ui/settings.rs`, `ui/settings/find.rs`, `loft-core/src/app_updates.rs`, `packaging/update-feed/make_appcast.py`): Check for Updates checks the complete signed feed inventory and its freshness (within 30 days, not older than one seen before) and shows up to date as of the signed feed's date, the version offered (with its feed date), or why not; Automatic Update Checks (off unless on) checks when the engine starts; Report a Problem opens the Help dialog | – | no |
| AI Agents ▸ Running now, Activity log, Apps that connect without asking, Agents working at once, Connect automatically, Saved copies | **Differs**: Running now, Activity log and Connect automatically (`ui/settings/agents_more.rs`); Apps that connect without asking and Agents working at once are missing, and Saved copies are in More ▸ Worktrees | medium | no |
| One plain page: each agent with status, plan, Sign out, Check again (`m18-agent-settings.md`) | **Has it** (`ui/settings/agents.rs`, `ui/settings/agent_row.rs`); global Coordinator / Threads model & live per-model effort defaults (`Project defaults`, `OpenCode Go` above `Free`, effort hidden when unsupported, reconciled on model change); binary, arguments and environment behind "More Settings…" | – | no |
| Plugins & Skills: a page for each agent with its plugins, own servers, apps, skills, helper agents, instructions (`docs/features/agent-plugins.md`) | **Has it** (piece 38) | large | no |
| A switch, Update, Sign In, Remove… or Move to Trash with Undo, for each | **Has it** (no Undo of the trash on Windows) | medium | no |
| An agent's own marketplace with a search, and a page for each plugin that says what it runs before it is added | **Has it** | large | no |
| OpenCode's plugins from npm by their name, and its plugin folder | **Has it** | small | no |
| + : a tool by address or command, a skill's folder, another marketplace, Claude Code's plugins to Antigravity (asks first) | **Has it** | medium | no |
| "Only in a Project" | **Has it** | medium | no |
| "From your agents" in a project: each thing once, with a switch per agent; "Always on" for Antigravity | **Has it** | medium | no |
| The same on the iPhone (`Remote/Host/RemoteHostPlugins.swift`) | **Has it** (piece 38, `aere-door/src/plugins.rs`), not tried with a real iPhone | – | no |
| Your own keys: OpenRouter, Anthropic, OpenAI, Gemini, Ollama, LM Studio, other; each is checked | **Has it** (`ui/settings/agent_keys.rs`, `loft-core/src/keys.rs`) | – | no |
| An API key in the place of an account for Claude Code, Codex and Antigravity (`own-api-keys.md`) | **Has it** (`loft-core/src/keys/own.rs`) | – | no |
| OpenCode's accounts listed and signed out | **Has it** (`loft-core/src/opencode_accounts.rs`) | – | no |
| "Tools & skills" of each agent: servers, sign in, remove | **Differs**: a list to look at (`ui/context_inspector.rs`) | medium | no |
| What new chats of each agent may do ("New chats start in") | **Has it** (`ui/settings/agents.rs`, `loft-config`), each agent in its own words | – | no |
| Sites and apps agents may use: list, take back, log, strict mode (`m18-agent-safety.md`) | **Differs**: asked per chat, no list (`loft-core/src/sites.rs`); much of it is for the browser only | medium | no |
| Usage: ring in the header, card with context, plan limits, tokens, cost (`inkwell.md`) | **Has it** (`ui/usage_card.rs`, `ui/usage_ring.rs`), with concentric twin rings (5-hour outer / weekly inner, tightest/reached priority, expired text-only meter guard, background fetch on thread/account transitions, one-shot `resets_at` refresh with zero idle polling), project cumulative tokens, `All agents` cumulative usage from the daemon's `token_totals` field (`ui/usage_totals.rs`), `All agents ›`, OpenCode's Go plan, and "Update Antigravity" | – | no |
| What pays for a chat | Has it (`ui/pay.rs`) | small | no |
| Agents are kept up to date | **Has it** (`loft-core/src/agent_updates.rs`) | – | no |
| First start for agents (`onboarding.md`) | **Differs**: "Which agents are yours?" (`ui/first_start.rs`), fits an app without a browser | small | no |
| The app calls itself Aere everywhere | **Has it** (piece 14: `packaging/app.conf`, binaries, data folder, socket, bundle id, icons, menus, About, page title, notifications and texts all say Aere Agents) | – | no |
| Report a Bug, Tips, Learn Aere | **Has it** (`ui/help.rs`), from the Help menu and command bar | – | no |

## 9. Notifications, background, machines

| What today's app does | Rust app now | Size | Blocks |
|---|---|---|---|
| Notification when a chat needs the person or is done; a press opens that chat; it goes when answered (`notifications.md`) | **Has it** (`ui/attention.rs`, `ui/store/notices.rs`): the desktop's own on Linux, GPUI's on the Mac and Windows, the browser's in a tab. Also told that a chat outside projects is done, which today's app leaves to its mark. Tried with stand-ins only, not on a Mac or Windows | – | no |
| Unread marks stay after a restart | **Has it**: the engine keeps them (`loft-store`, table `marks`), the same for every window. A window that is put away still counts as seen | – | no |
| Closing the app: agents go on, a mark in the menu bar, "Quit and Stop Agents", "Your agents are done" | **Has it** on the Mac (`ui/keep_working.rs`): the mark, its menu, the notification and the switch, which is on from the start. The Dock's own Quit leaves the engine and its agents running, where today they end. On Linux and Windows the agents go on and no mark shows it | small | no |
| Keep the computer awake while other devices may open its projects | **Has it** (piece 52: `aere-door/src/awake.rs`, `ui/settings/machines.rs`; macOS, Windows and Linux) | – | no |
| Pair machines with six digits, also over Tailscale (`your-machines.md`) | **Has it** (`ui/settings/machines.rs`). When this computer's own settings keep Aere from looking around the network, that isn't said | small | no |
| Connect a machine by its SSH address (`your-machines.md`) | **Has it** (`aere-door/src/ssh.rs`): detects a missing `aere`/`aere-agentsd`, an old one, and Tailscale SSH's sign-in prompt, and offers its link or the setup step for that machine from the sidebar (`ui/workspace/machines/said.rs`, `dialogs.rs`). Tried with a stand-in for `ssh` only | – | no |
| "Stay reachable": the engine starts at login (`Remote/Host/`) | **Has it** (`loft-config/src/login.rs`, `loft-ui/src/login_item.rs`, `loft-ui/src/keep_working.rs`, `loft-app/src/main.rs`): Start at login registers the computer's login item (macOS per-install LaunchAgent plist with legacy `SMAppService` cleanup, Linux XDG autostart, Windows per-user Run) with an ownership token, never replaces or deletes someone else's entry, and at login starts the engine out of sight with no window; not tried at a real login | medium | no |
| New project or chat on another machine ("Where") | **Has it** (`ui/project/sheet.rs` with `ui/workspace/machines/make.rs`: where it lives, a folder of that machine's; a new chat begins with its first message) | – | no |
| "localhost" in a chat of another machine opens that machine's site, "localhost:3000 on Mac mini" (`your-machines.md`, `Remote/Client/RemotePages.swift`) | **Has it** (`host/ports.rs`, `host/grants.rs`, `reach/sites.rs`, `ui/workspace/machines.rs`): the link opens `127.0.0.1` port from 43000 up on this computer, forwarded over the line to that machine's port, and the address field says "localhost:3000 on Mac mini" (`ui/panel/page.rs`). Only allowed non-phone machines, never Aere's door or `[web]` port. Not tried with two real machines | – | no |
| An agent there may use a tab of this computer's browser, with its own questions (`your-machines.md`, `Remote/Client/RemoteGuests.swift`) | **Has it** (`reach/guests.rs`, `loft-core/src/browser.rs`, `ui/workspace/machines/browser_ask.rs`): an explicit card per chat and site, never allowed by default; `url::Url`-parsed http(s) only (every loopback spelling is the other machine's), never a local file, uploads or recording, captures in memory only, a safe-encoded separate guest profile per chat deleted with its captures when it ends. Not tried with a real remote agent | – | no |
| A terminal of this computer on the iPhone or another machine, after a yes of its own here (`terminal.md`, `Remote/Host/`) | **Has it** (`door/host/shells.rs`, `ui/settings/machines.rs`). Not tried with a real iPhone | – | no |
| Another machine's terminals under its chats and on a page, with Touch ID first (`terminal.md`, `Remote/Client/`) | **Has it** (`ui/workspace/machines/terminals.rs`, `ui/owner.rs`). A window put into the Dock doesn't lock them, as it does today; Linux and Windows ask nobody who they are | small | no |
| This computer's screen on the iPhone or another machine (`screen.md`) | **Partly built** (pieces 42 and 43): wire, pacing, hands rules, bounds, door host/grants/marks/cooldown/local-priority, macOS `AXIsProcessTrusted` and crash-recovery held-state tracking, Settings controls, wish card and Stop pill. Live platform H.264 capture (ScreenCaptureKit/PipeWire/Graphics Capture) and OS input injection remain | medium | no |
| Cue, "Playful" (`cue-mascot.md`) | **Has it** (`aere-cue`), only in fewer places | – | no |

## In the Rust app, not in today's

These came with agentloft unless it says otherwise. For exactly the same app the owner may want them hidden, or kept on purpose.

**Seen without looking for them**, so they change the first impression. Since piece 34 they show by themselves only with Settings ▸ General ▸ "Show all tools" (`[ui] extras`, off at first); without it they have no entry in the menus, the command bar or Settings ▸ Shortcuts either, and no keys. Not hidden: the "Needs you" list, nested forks and the low-usage card.

- Panel tabs Files, Changes (stage, discard, commit, review comments, checks), Terminal, Browser, Device.
- Sidebar: "Needs you" list, pinned projects and threads, selecting several rows, nested forks.
- Under each answer: changed files, Copy, Fork, Retry, Undo changes; Copy under your own messages; ticks beside the chat for its turns.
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
- **The agent of a new chat** is the one of the chat the person began last, if it is there and signed in, else the first that is. Today's app also remembers one that was only picked.
- **Queue:** whether today's rule "one per turn" or "all together" after a turn matches wasn't followed to the end.
- **Codex's questions** come in two ways, both cards since the first try on a Mac: the ones it waits for, and those it asks in passing in a message, outside its Plan mode (`loft-harness-codex/src/asked.rs`). The second kind was tried with a stand-in and by today's Mac app's description of it, not yet with a signed-in Codex. Once answered, "You answered Codex" stands where the message was, here and on a phone.
- **Deleting a chat:** the agents' own copies are asked to go once Undo is over, as today; which agents do it (`Harness::forget`) was tried with stand-ins only.
- **Find in a chat** wasn't found in today's docs or code; it is listed as an extra.
- **A folder dropped on the sidebar** makes a project, or goes to the one that has it, as today (`ui/workspace/projects.rs`). Dragging one from a real file manager wasn't tried.
- **Coordinator's "Automatic" model** and **the away line's wording** are judged from the code's names, not from trying them.
