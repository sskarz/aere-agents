# What agents can call

`crates/aere-tools` has the tools Aere gives an agent: who gets which, their names, inputs and words, how a call is read, and the words of each answer. It is piece 5 of the rebuild. It does nothing that was asked: that is the engine's.

| Chat | Tools |
| --- | --- |
| A project's coordinator | `list_threads` `read_thread` `start_thread` `message_thread` `read_reports` `propose_threads` `resolve_thread` `memory` + artifacts |
| A project's thread | `list_threads` `read_thread` `message_thread` `ask_coordinator` `report` `memory` + artifacts, `update_status` |
| A chat outside projects | `memory` (while "Remember across chats" is on) + artifacts |

Artifacts are `create_artifact` `update_artifact` `edit_artifact` `list_artifacts` `read_artifact`. An agent whose own question tool doesn't reach Aere also gets `ask_person` in a project, and a chat that goes on from an earlier one gets `earlier_chat`.

`recorded/tools` holds the lists as the Mac app writes them (`tools/context-budget/fixtures` in sskarz/aere-browser at `9868185c`). A test holds ours to the same bytes. The browser's tools stand at the front of those lists, and are not ours.

## What changed from the Mac app

The lists, roles and skills are the same. Reading a call is stricter, and answers are safer against text that others wrote:

- A field of the wrong kind is refused in words. The Mac app takes it for a missing one, so `"done": "true"` reports without being done.
- A report, a message, a question, a note and a summary with characters that don't show are refused too. The Mac app looks only at titles, plans, `ask_person` and the status.
- A report has the limit of a message, 8,000 characters. It had none.
- `resolve_thread` refuses `reopen` together with `stop`.
- A thread's title and state stand inside the fence in `read_thread`'s answer, as its messages do.
- A long answer is also held to a number of bytes: one character can go on for megabytes.

## Ours or agentloft's

agentloft has about 70 tools of its own (`crates/loftd/src/mcp*.rs`), and every chat gets all of them. Those in `mcp.rs` alone are about 36,000 characters, some 10,000 tokens in every request. Our longest list, a coordinator's, is about 2,700 (as Claude Code gets it). Where one does the same as ours, one goes:

| agentloft's | Ours | Stays | Why |
| --- | --- | --- | --- |
| `list_threads`, `read_thread` | the same names | ours | Two tools can't share a name. Ours are for one project, name threads `t2`, fence what threads wrote, and say who wrote a message. Theirs also reads threads that the person @-mentioned: worth adding to ours when the engine is there. |
| `spawn_thread` | `start_thread` | ours | It passes on the person's own words, holds to 6 threads, and leaves model, effort and permissions to the person. Theirs lets the agent choose those. |
| `send_to_thread` | `message_thread` | ours | It tells the reader that an agent wrote, has limits a minute and on messages to and fro, and reaches other projects' coordinators. |
| `stop_thread` | `resolve_thread` | ours | It stops a thread at work only after the person said so. |
| `wait_for_threads`, `thread_status` | the coordinator's inbox, `list_threads` | neither of theirs | Aere wakes the coordinator when a thread is done. Waiting in a turn costs tokens and holds the chat. |
| `show_ui` | `create_artifact` | ours | Artifacts have versions and a shelf. A page of `show_ui` can also send words that it wrote as the person's next message, on a click. |
| `list_agents` | the `agent` input | ours | The list is in the tool, and an agent that isn't set up is refused in words. |
| `get_settings`, `change_setting`, `save_theme`, the project tools | none | neither | Settings and projects are the person's. |

These have nothing of ours beside them:

- **Keep:** `request_secret` and `delete_secret` (a password never enters the chat) and `get_thread_diff` (a coordinator can look at the work, not just read about it). `docs/rules.md` asks for a security review first.
- **Decide with their pieces:** the automations, and the `browser_*` and `device_*` tools. The browser's are most of the 10,000 tokens. The Mac app has two (`browser_script`, `browser_act`) after a test in which its 21 older ones cost more tokens for the same tasks. An agent should get the device tools only when the person opened a device.

## For whoever joins this to the engine

- Remove agentloft's tools above in the same change that adds ours, or agents get both.
- Give each connection the list of the seat it got first (`listChanged: false`). A list that changes makes an agent read its whole conversation again.
- `Seat::instructions` takes the browser part's words from outside: they are the browser piece's.
- A new agent in `Agent::ALL` changes the lists, so record them again, or say in the test why they differ.
- On a Mac, install the skills' `text(true)`. The browser app writes the same files, and each would undo the other's.
- `aere-projects` names `~/.aere/copies` as the place of threads' copies. Keep the folder there or change the skill in both apps.
