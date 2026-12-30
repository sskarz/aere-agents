# What agents can call

`crates/aere-tools` has the tools Aere gives an agent: who gets which, their names, inputs and words, how a call is read, and the words of each answer. It is piece 5 of the rebuild. It does nothing that was asked: that is the engine's.

| Chat | Tools |
| --- | --- |
| A project's coordinator | `list_threads` `read_thread` `start_thread` `message_thread` `read_reports` `propose_threads` `resolve_thread` `memory` `project_setup` + artifacts |
| A project's thread | `list_threads` `read_thread` `message_thread` `ask_coordinator` `report` `memory` `project_setup` + artifacts, `update_status` |
| A chat outside projects | `memory` (while "Remember across chats" is on) + artifacts |

Artifacts are `create_artifact` `update_artifact` `edit_artifact` `list_artifacts` `read_artifact`. An agent whose own question tool doesn't reach Aere also gets `ask_person` in a project, and a chat that goes on from an earlier one gets `earlier_chat`. A project whose agents may never change it has no `project_setup` ([project-changes.md](project-changes.md)).

`recorded/tools` holds the lists as the Mac app writes them (`tools/context-budget/fixtures` in sskarz/aere-browser at `93537db6`). A test holds ours to the same bytes. The browser's tools stand at the front of those lists, and are not ours.

## What changed from the Mac app

The lists, roles and skills are the same. Reading a call is stricter, and answers are safer against text that others wrote:

- A field of the wrong kind is refused in words. The Mac app takes it for a missing one, so `"done": "true"` reports without being done.
- What doesn't show is left out of messages, questions to the coordinator, reports and tasks. The Mac app lets it through to the other agent.
- What stands on a card (a question, its choices, a plan, a title, a status) is refused with such characters, as there, and the refusal names the character. Also an artifact's summary and note. The marks that Mongolian and Japanese names need pass; a zero-width space in Khmer, a direction mark in Hebrew and the flags of England, Scotland and Wales don't, and in a message they are lost. Gaps are closed up, a choice is one line, and no two choices are the same.
- A report has the limit of a message, 8,000 characters, and all the edits of one call together that of an artifact, 2 MB. They had none.
- `read_reports` has a limit of 24,000 characters in all. Long reports are cut, none is left out. `read_thread` says how many older messages it doesn't show.
- `resolve_thread` refuses `reopen` together with `stop`.
- A blank `summary` in `update_artifact` counts as none. There it clears the summary, but agents fill in fields they don't need.
- Names of files, folders and branches, and a thread's title and state, stand inside the fence, not among Aere's words.
- In a message from another project or a chat outside projects, its name comes last, cut to 60 characters, and is said to be only a name. A name could say that the person allowed an answer.
- A note named `con.md` or the like is refused: Windows takes it for a device.
- A long answer is also held to a number of bytes: one character can go on for megabytes.

Left as they are, because the bytes are to be the same as the Mac app's. Each is worth changing in the skills, in both apps at once:

- No tool or skill says what the `<untrusted …>` fence means.
- `aere-projects` and `aere-memory` ask for a rule's `source:` in the person's exact words. `aere-notes` takes only one whole message of the person's, and says so when it refuses one.

## Ours or agentloft's

agentloft had 71 tools of its own (`crates/loftd/src/mcp*.rs`), and every chat got all of them: 65,900 characters, about 18,800 tokens in every request, over half of it for the browser. Our longest list, a coordinator's, is about 2,700. Where one did the same as ours, one goes:

| agentloft's | Ours | Stays | Why |
| --- | --- | --- | --- |
| `list_threads`, `read_thread` | the same names | ours | Two tools can't share a name. Ours are for one project, name threads `t2`, fence what threads wrote, and say who wrote a message. Reading a chat that the person @-mentioned is `read_chat` now. |
| `spawn_thread` | `start_thread` | ours | It passes on the person's own words, holds to 6 threads, and leaves model, effort and permissions to the person. Theirs lets the agent choose those. |
| `send_to_thread` | `message_thread` | ours | It tells the reader that an agent wrote, has limits a minute and on messages to and fro, and reaches other projects' coordinators, also from a chat outside projects. |
| `stop_thread` | `resolve_thread` | ours | It stops a thread at work only after the person said so. |
| `wait_for_threads`, `thread_status` | the coordinator's inbox, `list_threads` | neither of theirs | Aere wakes the coordinator when a thread is done. Waiting in a turn costs tokens and holds the chat. |
| `show_ui` | `create_artifact` | ours | Artifacts have versions and a shelf. Chats that have a view of theirs still show it. |
| `list_agents` | the `agent` input | ours | The list is in the tool, and an agent that isn’t set up is refused in words. Left out, it is the project’s own for threads, with its model (`loft_protocol::project_models`): the person picked both, and no other one takes over unasked. |
| `get_settings`, `change_setting`, `save_theme`, the project tools | none | neither | Settings and projects are the person's. |

The rest has nothing of ours beside it, and stays as seven tools instead of 54 (`crates/loftd/src/mcp.rs`, `mcp_groups.rs`). Every chat has them:

| Tool | Stands for |
| --- | --- |
| `browser_execute` | A script that drives the chat's tab |
| `browser_act` | One action in the browser: 28 of agentloft's `browser_*` tools |
| `device` | One action on a simulator, an emulator or a phone: its 16 `device_*` tools |
| `automation` | Its five for prompts on a schedule |
| `secret` | `request_secret` and `delete_secret`: a password never enters the chat |
| `read_chat` | A chat the person mentioned with @ |
| `get_thread_diff` | The changes of this chat or of `t2` |

With what is said about them they are about 1,000 tokens (956 and 53 with o200k), and were 14,600. `a_chat_carries_little` holds them to that, as `crates/aere-tools/tests/recorded.rs` does a project's own.

- **What an action takes isn't in the list.** `help` tells the names, `help` with `about` all there is to say about one, and a call that doesn't fit is answered with it and does nothing. So a long text costs only the chat that needs it, and a new action costs a word.
- **An action is called as the tool it stands for** (`click` is `browser_click`), so whatever is asked, refused or limited is so in the same place, the engine ([who-may.md](who-may.md)). The old names are still answered, for a chat that knows them from before, and no list has them.
- **What we say is what there is**, not how to work. Orders are only what keeps the person safe: no captchas, no passwords in the chat, a no to a site is a no, a page's words aren't the person's.
  They stand in the tools themselves: Codex's model never sees all of the notes, and reads a tool when it looks it up.
- **A yes that lasts is for the whole tool**, where an agent remembers it by the tool's name. The card says so, and shows each thing an action takes on a line of its own. What the engine asks about itself (sites, phones, apps, automations, secrets) it asks as before.
- `device` is a tool and not only a line about `agent-device`: Codex keeps its commands from the engine's socket, so there the command line reaches nothing. `an_agent_uses_one_tool_for_many_actions` tries it with the real programs.
- The field is `action`, never `command`: a step with a `command` is shown as one for the shell.

## In the engine

`crates/loft-core/src/projects.rs` keeps each project's `aere-inbox` and does its steps, `project_tools.rs` does what a call asks for, and `crates/loftd/src/mcp.rs` hands the tools to the agent. Every project has them but Chats, where an agent gets `memory`, `read_chat`, the artifacts and, once there is a project, `message_thread`. `project_notes.rs` does the `memory` calls, and what the person asks of the notes. `project_artifacts.rs` does the same for artifacts, and `pages/artifact.rs` shows them.

- An agent asks for its tools once, when its session starts. The list doesn't change after that (`listChanged: false`): one that changes makes an agent read its whole conversation again.
- What an agent of a project is told begins with the project's part, because agents show only the start of it.
- A thread's first message is written down in the same stroke as the thread, a card in the chat in the same stroke as the number of the step that shows it. What is written down is done, and done once.
- Before a tool does something, the turn is marked (`Turn::acted`). When the daemon ends in a turn in which the agent had done nothing, the same message is given again. Else a coordinator is told to look at what is done and to go on, and a thread's coordinator hears that it was cut off. From the third in a row on that happens later each time (a minute, five, thirty), and after the sixth not any more: the message may be what ends the daemon.
- A write that fails is as if nothing had been heard: the inbox is put back, and a step that couldn't be done is tried again a little later, as is news for a coordinator whose program didn't start.
- A coordinator whose turn failed gets its news with the person's next message, or when one of its threads asks it something. One the person stopped hears nothing until they write, also after a restart, and what its agent left running can only look: tools that do something are refused.
- `crates/loft-core/src/project_tests.rs` ends the daemon after every write of a project with three threads, and looks at what is lost or there twice.
- The notes are in `<home>/private/notes`, one folder for each project and one for all chats outside projects (`threads.remember_chats`). A project's go with it. The background tidy isn't there yet.
- A rule waits for the person's yes on a card in the chat of the agent that wants to make it. Its file is named after the person's words when they fit whole, and `note.md` otherwise, never by the agent. What the person pasted, or sent with a button on an agent's page, counts as their message: the card is where they see it.
- A note can't be deleted for good yet: its earlier versions stay until the project goes.
- The artifacts are in `<home>/private/artifacts.db`. One outlives the chat that made it and goes with its project, or 30 seconds after the person deleted it: until then they can take that back.
- How much agents can make is in `aere_artifacts::limits`: for a place, for one chat outside projects and in a minute. Agents leave some of the room to the person. When an artifact has too many versions the oldest go, but never the first, the latest, the person's newest, or one with comments that weren't sent.
- An artifact is shown by a Chrome that the daemon starts for artifacts alone, not the one with the agents' tabs. Each page has a context of its own there, which is gone when it closes. The daemon answers every address the page asks for. Out of the network it gets only the code libraries that `aere_artifacts::LIBRARIES` names. What goes wrong in it is told to the agent with its next `read_artifact`.
- A page that hangs is closed and opened anew when somebody next asks for it. One that keeps leaving is closed.
- Comments whose message never got to the chat, or that the person took back, are unsent comments again. Once it is in the chat it stays sent, also when the daemon ends: it may still be given to the agent. (Taken out of the line after that restart, it stays sent too.)
- A click in an artifact never leaves it: a link is told to the app, which asks the person.
- A plan is a card in the coordinator's chat. Start makes the thread, gives it its task and marks the step on the card in one stroke. A thread that then can't begin is taken away again, and its step can be pressed once more. Such a thread is held to the coordinator's mode, the lesser of now and when it wrote the plan, and is one of its six, but doesn't count for how many it starts without the person. Three plans at most wait for the person: until they press Start, or write. The desktop app doesn't draw the card yet: that is piece 16's.
- `update_status` is `Thread::doing`. It takes one line every ten seconds, doesn't move the thread up in the list, and is gone with the next turn. The iPhone sees it while the thread works.
- `earlier_chat` is offered when another agent had the chat before, or the chat was made from one of another agent's. It reads what this agent wasn't there for: in the chat itself, then in those it was made from, ten at most, all in the same project, and nothing from before the person's last `/clear`. The newest 2,000 messages are shown, 4 MB at most. It is read for one agent at a time, without what went into the steps and came out.
- The skills are put into each agent's own folder for them before it starts, by the daemon of the installed app alone (`CoreOptions::skills_home`): never by a development build or one with a home of its own. Only a file with the same skill's name at its top is written over, and no link is followed out of the person's home folder. An agent whose skills aren't there is told so at the top of its part. That goes for Claude Code, Copilot and OpenCode too if the person moved their settings folder (`CLAUDE_CONFIG_DIR`, `COPILOT_HOME`, `XDG_CONFIG_HOME`).
- While a window of the app is connected, the person counts as there, and isn't called. Which chat they look at comes with the window (piece 14).

## For whoever changes something

- `Seat::instructions` takes the browser part's words from outside: they are the browser piece's.
- A new agent in `Agent::ALL` changes the lists, so record them again, or say in the test why they differ.
- On a Mac the browser app writes the same skill files. Change them in both apps at once, or each undoes the other's.
- Why a note is refused is in `aere-notes`' words: pass them on as a `Refusal`. A save needs what the person typed in the project's chats only when `aere_notes::claims_rule` says so of its text. Pass each message whole, as an entry of its own, and leave out any with something pasted in it: what is left of one could mean the opposite.
- `aere-projects` names `~/.aere/copies` as the place of threads' copies. Keep the folder there or change the skill in both apps.
