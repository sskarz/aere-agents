# Who may ask the engine for what

The engine (`agentloftd`) does what it is asked over a socket on this computer. Whoever asks first says who they are, with a key. Without a good one nothing else they say is read.

## The keys

| Who | Its key | Where it is |
|---|---|---|
| **The app**, and the person's own commands | New each time the engine starts | `<home>/private/app.key`, a file only the person's account can read |
| **An agent** | New for each session of a thread, good until that session ends | Given to the agent's program in its environment, `AGENTLOFT_SESSION_PASS`. Never in arguments, a log or a file of ours |
| **A browser elsewhere** | Pairing (ADR-0016). The link's secret is new each time the engine starts; a browser that has paired stays signed in | The web listener, not the socket. The link's secret is kept in no file (on Linux, *Open in browser* puts it in one for 20 seconds), the browsers' only as hashes |

- The key is the first message, alone, with 10 seconds to arrive and 1 KB at most. A wrong one gets the same answer as none.
- What the caller says about itself after that (`from`, a thread's id, the kind of client) gives it nothing: who it is comes from the key.
- When a session ends, its key opens nothing any more, and the connections made with it are closed.
- Another computer over SSH signs in to this one as the person. `agentloftd bridge` reads the app's key there; it never travels.

## What each may do

**The app** may ask for everything.

**An agent** reaches its own thread and what its project allows. It never answers for the person, changes settings, or reads another project, whatever its permission mode. It can't subscribe to anything either. The words in the table:

- **no**: refused.
- **yes**: allowed; it touches no thread, or only what the note says.
- **own**: for its own thread only.
- **project**: for threads of its project, those it started or was started from, and those the person named to it with @ in a message of their own. Chats without a project read nothing of each other.
- **asks**: the person is asked in the agent's thread first, and shown what they say yes to (of a long prompt, its beginning and how long it is). In full access they aren't, except for a secret.

What it may then do depends on its thread's permission mode: `crates/loft-core/src/agent_limits.rs`. Besides:

- It gives nothing more than it has: a thread it starts, an automation it saves and the thread that one goes on in get no more than its own mode. Should the person give that thread more later, an automation an agent saved last starts a new one. It stays the agent's while its words are, whatever else of it the person changes.
- For a thread it starts in a new worktree, the project's setup command is asked about each time, below full access.
- A phone of the person's plugged in to this computer is asked about, below full access. A yes holds for the session.
- An automation's prompt is 256 KB at most, a message to the engine 32 MB, and all of its programs together have 64 requests running at most. One runs until its answer is read; a program that leaves one unread for 30 seconds is cut off.
- A web site is asked about before its browser uses it, below full access. A yes holds until the turn ends or until the engine stops, as the person chooses, for that thread only (ADR-0017 §11).
- The browser it drives doesn't reach the engine's own web page at its port or names, unless a proxy set for the whole computer takes it there; it would still have to pair. When web access is turned on or changed, that browser starts again and its tabs close.
- Each project has a browser of its own, so its agents don't have the sign-ins the person made in another project's. All chats without a project share one.

**A project's own tools** go through `agent_tool_call`, and `crates/loft-core/src/project_tools.rs` does them. Which there are depends on the chat's part: a coordinator's and a thread's differ, and a chat outside projects has none. With them an agent

- lists and reads the threads of its project, and writes to them; a coordinator also to another project's coordinator, by that project's name. Only to one with no more than its own mode. If the person gives a thread more while such a message waits there, its first one included, it stays in line until the person sends it, also after a restart. A name that no project has is answered with the names there are, 40 at most.
- asks its coordinator something, if it is a thread, whatever the coordinator's mode is. The question says that an agent wrote it.
- starts threads and puts them away, if it is the coordinator. Six that it started are open at once at most, those it opens again among them; the person's own don't count. After 24 without a word from the person it starts no more. It stops one at work only in a turn that the person's own message began.
- has a thread work in the folder its coordinator works in, or in a copy of it. What two threads write in the same folder, each can read.
- is named, by the engine, as the one who wrote, in the chat and at the top of what the other agent gets: nothing it writes arrives as the person's, also when an automation it saved sends it. Where the person's message is passed on, the engine takes it from the chat.
- fills the person's composer with a button on a page it made, and sends nothing with it.
- can send so much in a minute, and two agents write to and fro only so often before the person writes. All lengths have limits (`aere_tools::limits`).

A coordinator can ask another project's something, and that one answers from what it knows, what its threads told it among it. So an agent reads no other project, but may be told about one. Such a message stands in both chats.

The person's Stop on a coordinator holds: nothing but their own message has it go on. It doesn't stop the coordinator's threads, which each have a Stop of their own.

A card in the coordinator's chat is allowed only if it shows all that is asked for: a shell command, or a tool with nothing to it. Any other says that there is more, and can be denied there or answered in the thread.

**A browser elsewhere** is the person at another computer, held back where that computer could do harm on this one:

- **limits**: within what the note says.
- **terminal**, **browser**: only where that is allowed for the web (`[web] allow_terminal`, `allow_browser`). Unset, it is while only this computer can reach the page, and isn't otherwise. With either, a browser that has paired can do what a shell here can (ADR-0016).

## The private folder

`<home>/private` holds what is the engine's own: the app's key, every conversation, the settings with agents' variables, who is signed in from elsewhere, the logs, the agents' browser. Agents have no business there, so those that can be are told to keep out of that one folder when they start. It is the one setting Aere adds that nobody picked: nothing is written to the person's own settings, and whatever else the agent may do stays as it was. (One exception: where the project itself holds the folder, OpenCode shows the model its `read` and `edit` tools even if the person's settings take them away. Using them is refused all the same.)

| Agent | How it is told | What it holds back |
|---|---|---|
| Claude Code | `--disallowedTools "Read(//…/private)"` | Its file tools, through links too, and shell commands that name the folder or a file in it (`cat` and its like), in every mode |
| OpenCode | `OPENCODE_PERMISSION` in its environment | Its file tools, and shell commands that name the folder, as long as the person hasn't allowed a folder above it for good, or folders outside the project for one of their agents. Not through a link, and not a shell command where the project itself holds the folder |
| Codex | Not told | It could only be with a setting that also takes the network from commands the person approves. Its sandbox lets a command read the folder, but not connect to the engine, unless the person's settings give its commands the network |
| Copilot, Antigravity, Kiro and other agents | Not told | |

- A program an agent starts reads what the person can read: a script that opens the file isn't held back by any of this.
- The folder is marked to be left out by searches (`.ignore`) and by git (`.gitignore`), for a project that holds it: no diff or checkpoint has it.
- The agents' browser uploads nothing from it, and opens nothing in it below full access.
- A question asked on the side (a title, a suggestion) runs without this.
- A home that has these files where agentloft keeps them (beside `private`, not in it) is left as it is: it may be agentloft's own. The engine starts new in `private` and reads nothing of the old ones.
- What the real programs make of it is tried by `crates/loftd/tests/real_agents.rs`, on each system, with the versions in `tools/real-agents`.

## What this can't stop

- **A program that runs as the person, outside any sandbox, can read the person's files.** That includes `private/app.key`, and with it the program can do whatever the app can. It can also read what other programs of the person's were started with, an agent's key among it, where the system shows that. An agent in full access is such a program, and so is any command the person allows outside a sandbox. Several agents' own tools also read files outside the project without asking; what keeps such an agent from using what it read is that it can't start a program that connects without its mode allowing that, or the person.
- **A mode is as strict as the agent's own program makes it.** Aere Agents tells the program which mode it runs in and answers what it asks; it doesn't stand between the program and the computer.
- An agent's program holds its key and can hand it on, or print it. Whoever has it is that agent until the session ends, another agent included.
- What was asked for while the session ran may still finish after it: a script in the browser (on sites the person allows that thread, also later), a thread it started.
- The person's account on this computer, and its administrator, can look into the engine's memory.
- How many connections an agent's programs hold open isn't limited, only what runs on them.
- Simulators and phones belong to the computer, a browser's sign-ins to its project, not to a thread. An agent that uses them sees what another left there. A simulator or a phone may also reach what this computer serves, the engine's web page among it when that is turned on; it still has to pair there.

## A new request

Add it to `Request`, and it doesn't build until `Core::handle_agent` and `Core::check_remote` say who may make it: neither has a catch-all. Then add one of it to `crates/loft-protocol/testdata/requests.json` and a row here. The tests read this page: `every_request_is_answered_as_the_page_says` (`loft-core`) and `the_app_may_make_every_request` (`loftd`) fail while a request is missing, or is answered in another way than its row says.

## Every request

### People, projects and settings

| Request | An agent | A browser elsewhere | |
|---|---|---|---|
| `ping` | yes | yes | Is anybody there |
| `add_project` | no | limits | Only under the folder new projects go in |
| `create_project` | no | limits | The same |
| `clone_project` | no | limits | The same |
| `rename_project` | no | yes | |
| `remove_project` | no | yes | |
| `set_project_icon` | no | limits | A picture from the project's own folder |
| `set_project_defaults` | no | yes | |
| `project_icon` | no | yes | |
| `project_actions` | no | yes | |
| `get_settings` | no | yes | Elsewhere: agents' variables and arguments are left out |
| `change_setting` | no | limits | How it looks and behaves, not what runs |
| `reload_config` | no | yes | |
| `save_theme` | no | yes | |
| `delete_theme` | no | yes | |
| `ui_files` | no | yes | Elsewhere: without secrets |
| `put_ui_state` | no | yes | |
| `list_prompts` | no | yes | |
| `save_prompt` | no | yes | |
| `delete_prompt` | no | yes | |
| `usage_report` | no | yes | |
| `git_hub_login` | no | yes | |
| `shutdown` | no | no | |

### Threads

| Request | An agent | A browser elsewhere | |
|---|---|---|---|
| `create_chat` | no | yes | |
| `create_thread` | no | yes | |
| `open_coordinator` | no | yes | The one chat that plans a project's work |
| `press_card` | no | yes | The person's answer on a card in the coordinator's chat |
| `set_thread_resolved` | no | yes | |
| `agent_tools` | yes | no | The project's tools its own chat has |
| `agent_tool_call` | yes | no | A call of one of those: see *A project's own tools* |
| `spawn_thread` | no | no | agentloft's own. Agents start threads with their project's tools |
| `send_message` | no | limits | Speaks as the person. Elsewhere: no file by its path |
| `steer` | no | limits | The same |
| `enqueue` | no | limits | The same |
| `dequeue` | no | yes | |
| `move_queued` | no | yes | |
| `send_queued` | no | yes | |
| `resume_at_reset` | no | yes | |
| `interrupt` | no | yes | Stops the running turn |
| `stop_subagent` | no | yes | |
| `respond_request` | no | yes | The person's answer to an approval or a question |
| `list_threads` | no | no | agentloft's own, as above |
| `read_thread` | project | no | |
| `thread_outcome` | own | no | What it runs with |
| `get_diff` | project | yes | |
| `thread_items` | no | yes | |
| `search_threads` | no | yes | |
| `rename_thread` | no | yes | |
| `set_draft` | no | yes | |
| `set_permission_mode` | no | yes | |
| `set_model` | no | yes | |
| `set_effort` | no | yes | |
| `set_thread_harness` | no | yes | |
| `set_thread_workspace` | no | yes | |
| `fork_thread` | no | yes | |
| `revert_turn` | no | yes | |
| `retry_turn` | no | yes | |
| `archive_thread` | no | yes | |
| `unarchive_thread` | no | yes | |
| `delete_thread` | no | yes | |

### Agents and automations

| Request | An agent | A browser elsewhere | |
|---|---|---|---|
| `agent_info` | no | yes | |
| `plan_limits` | no | yes | |
| `ask_once` | no | yes | |
| `probe_harness` | yes | yes | An agent: without the person's account and where the program is |
| `update_harness` | no | no | |
| `list_models` | yes | yes | |
| `list_commands` | no | limits | In a project's or a thread's folder |
| `list_automations` | yes | yes | An agent: its project's, and those it made |
| `save_automation` | project, asks | yes | An agent: with no more than its own mode |
| `set_automation_enabled` | no | yes | |
| `delete_automation` | project, asks | yes | |
| `run_automation` | project, asks | yes | |
| `request_secret` | own, asks | no | The person types it; the agent gets a file |
| `submit_secret` | no | yes | The person's answer to that |
| `delete_secret` | yes | no | Only a file `request_secret` made |

### Files and work in the project

| Request | An agent | A browser elsewhere | |
|---|---|---|---|
| `list_dir` | no | yes | An agent has its own tools for files, held to its own limits |
| `read_file` | no | yes | |
| `write_file` | no | yes | |
| `read_path` | no | yes | Elsewhere: work folders, and files an agent named |
| `files_exist` | no | yes | The same |
| `find_files` | no | yes | |
| `inspect_workspace_context` | no | yes | |
| `list_branches` | no | yes | |
| `merge_thread` | no | yes | |
| `clean_up_worktree` | no | yes | |
| `restore_branch` | no | yes | |
| `worktree_leftovers` | no | yes | |
| `remove_worktree_leftovers` | no | yes | |
| `git_file_action` | no | yes | |
| `git_apply_patch` | no | yes | |
| `create_pull_request` | no | yes | |
| `refresh_pull_request` | no | yes | |
| `pull_request_details` | no | yes | |
| `list_issues` | no | yes | |
| `list_ports` | no | yes | |
| `list_verify_checks` | no | yes | |
| `run_verify` | no | terminal | |
| `terminal_open` | no | terminal | |
| `terminal_input` | no | terminal | |
| `terminal_resize` | no | terminal | |
| `terminal_close` | no | terminal | |
| `list_terminals` | no | terminal | |

### Browser and devices

| Request | An agent | A browser elsewhere | |
|---|---|---|---|
| `browser_call` | own | no | All of an agent's browser tools. Each site is asked about, below full access |
| `page_open` | no | browser | |
| `page_open_file` | no | browser | |
| `page_list` | no | browser | |
| `page_navigate` | no | browser | |
| `page_input` | no | browser | Elsewhere: a view's always |
| `page_resize` | no | browser | The same |
| `page_selection` | no | browser | The same |
| `page_close` | no | browser | |
| `page_zoom` | no | browser | |
| `page_emulate` | no | browser | |
| `page_clear_data` | no | browser | |
| `page_capture` | no | browser | |
| `page_annotate` | no | browser | |
| `page_unpin` | no | browser | |
| `page_handoff_done` | no | browser | The person is done with a tab an agent handed them |
| `show_view` | own | no | |
| `view_open` | no | yes | |
| `view_theme` | no | yes | |
| `view_state` | no | no | |
| `view_keep` | no | no | |
| `device_list` | yes | browser | Devices are the computer's, not a thread's. An agent: the person's phones once asked, here and below |
| `device_boot` | own | browser | |
| `device_shutdown` | yes | browser | |
| `device_input` | own | browser | |
| `device_capture` | own | browser | |
| `device_app` | own | browser | Elsewhere: installs nothing |
| `device_set` | yes | browser | |
| `device_settings` | yes | browser | |

### Web access and dictation

| Request | An agent | A browser elsewhere | |
|---|---|---|---|
| `web_status` | no | no | |
| `web_rotate_token` | no | no | |
| `web_revoke_session` | no | no | |
| `web_revoke_all_sessions` | no | no | |
| `voice_status` | no | yes | |
| `voice_download` | no | yes | |
| `voice_cancel_download` | no | yes | |
| `voice_remove_model` | no | yes | |
| `voice_transcribe` | no | yes | |
| `voice_cleanup` | no | yes | |
| `voice_unload` | no | yes | |
| `voice_live_start` | no | yes | |
| `voice_live_feed` | no | yes | |
| `voice_live_finish` | no | yes | |
| `voice_live_cancel` | no | yes | |
