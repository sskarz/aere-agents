# Who may ask the engine for what

The engine (`aere-agentsd`) does what it is asked over a socket on this computer. Whoever asks first says who they are, with a key. Without a good one nothing else they say is read.

## The keys

| Who | Its key | Where it is |
|---|---|---|
| **The app**, and the person's own commands | New each time the engine starts | `<home>/private/app.key`, a file only the person's account can read |
| **An agent** | New for each session of a thread, good until that session ends | Given to the agent's program in its environment, `AERE_AGENTS_SESSION_PASS`. Never in arguments, a log or a file of ours |
| **The person's iPhone or another machine of theirs** | A key of its own, which it made itself. The person said yes to it here, once, after comparing six digits on both sides | The door (`crates/aere-door`), not the socket: a port of its own, or SSH. This computer's own key and the list of devices are in `<home>/private/door` |
| **A browser elsewhere** | Pairing (ADR-0016). The link's secret is new each time the engine starts; a browser that has paired stays signed in | The web listener, not the socket. The link's secret is kept in no file (on Linux, *Open in browser* puts it in one for 20 seconds), the browsers' only as hashes |

- The key is the first message, alone, with 10 seconds to arrive and 1 KB at most. A wrong one gets the same answer as none.
- What the caller says about itself after that (`from`, a thread's id, the kind of client) gives it nothing: who it is comes from the key.
- When a session ends, its key opens nothing any more, and the connections made with it are closed.
- `aere-agentsd attach` shows the app's key too, but what comes over it is a device at the door, not the app: the person is asked about it.
- All connections with one key together: 64 open, 64 requests running, 32 MB of messages being sent or read, and 64 MB of answers that weren't read yet (and 16 KB more for each connection, for short ones). Past that an answer says only that there was no room for it. Whoever takes nothing for 30 seconds is hung up on, the app too: it connects again.
- Another computer over SSH signs in to this one as the person. `aere-agentsd bridge` reads the app's key there; it never travels.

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
- A phone of the person's plugged in to this computer is asked about before it is used, and any device, a simulator too, before an app is installed or removed there or its permissions change (what it taps on a simulator isn't asked about); below full access. A yes holds as one to a site does, for that device.
- An automation's prompt is 256 KB at most, a message to the engine 32 MB, and all of its programs together have 64 requests running at most. They have 64 connections at most, and 64 MB of answers waiting to be read. A program that takes nothing of its answers for 30 seconds is cut off.
- A web site is asked about before its browser uses it, below full access. A yes holds until the turn or the agent's session ends, or until the engine stops, as the person chooses, for that thread only (ADR-0017 §11).
- The browser it drives doesn't reach the engine's own web page at its port or names, unless a proxy set for the whole computer takes it there; it would still have to pair. When web access is turned on or changed, that browser starts again and its tabs close.
- Each project has a browser of its own, so its agents don't have the sign-ins the person made in another project's. All chats without a project share one.

**A project's own tools** go through `agent_tool_call`, and `crates/loft-core/src/project_tools.rs` does them. Which there are depends on the chat's part: a coordinator's and a thread's differ, and a chat outside projects has the memory, its artifacts and, once there is a project, `message_thread` to a project's coordinator. With them an agent

- lists and reads the threads of its project, and writes to them. It writes to another project's coordinator too, by that project's name, and so does a chat outside projects, which has no other project tool. Only to one with no more than its own mode. If the person gives a thread more while such a message waits there, its first one included, it stays in line until the person sends it, also after a restart, when a card or the project's setup held it up, and when it would go on by itself after a limit. A name that no project has is answered with the names there are, 40 at most.
- begins the chat of another project's coordinator with its message, if nobody wrote there yet. Not while the person can still take back that they deleted the one before, not in an archived project, and only with the agent the person picked for it, or else the one they last began a chat with (the writer's, if that one isn't there any more). If that agent picks its mode itself, nobody knows yet which one it will be: it then gets the one the person's settings name, and only if the writer has as much (`hold_first` in `crates/loft-core/src/project_tools/across.rs`).
- answers a thread of another project, or a chat outside projects, that wrote to it, by the address in the engine's line above the message (`chat-1a2b3c4d`). The address works in the chat that got the message and nowhere else, whoever says it there: the engine looks for the message, not for the words. So nobody writes first to another project's thread or to a chat outside projects.
- may answer one that has more than itself: that one asked. Only the very chat that wrote, not its project or another coordinator chat that the person began there since, and an answer isn't something to be answered: it gives the other side no such leave.
- gets no turn when what it wrote outside its project is lost because the other agent couldn't start after all. The person reads it, in a line in the chat that wrote (`say_it_cant_start` in `across.rs`), which names only who was written to, as that one is called now. What others outside had in line there goes too, for good; what waits for the person stays. A lost message counts as none: it goes to no agent that takes the chat over, and opens no way to answer. Only the person can still send one that a turn had begun with, with Retry in the chat that it was for: the chat that wrote says so then, and its agent can't send the same again. An agent that is there and refuses one message loses only that one, not what others have in line.
- has an answer to a chat outside projects sent when the engine starts again, if it was still in line there. Not to one that the person stopped or put away, that a limit holds, or where the person has something in line too.
- reads in its own chat what was said there before another agent went on with it, and in the chats of the same project that it was made from.
- asks its coordinator something, if it is a thread, whatever the coordinator's mode is. The question says that an agent wrote it.
- says that it is stuck, if it is a thread. A person who is away gets a notification with the thread's words: one for each thread until they are back, however often it says so.
- starts threads and puts them away, if it is the coordinator. How many is its choice: there is no limit on their number, nor on what a turn does that it doesn't end, until the person stops it. What holds the threads' turns back is the computer's memory (`crates/loft-core/src/turns.rs`). But what they report doesn't wake it for ever: six times before the person writes, or twice for each thread when that is more, where threads that it started in answer to such news add 40 at most in all; and twice for each thread along with one of those (`SAME_ROUND`). After that its chat says so and the news waits for the person (`crates/aere-inbox/src/talk.rs`, `allowance`). Another project's message to it counts like a word of the person's here, and those have a limit of their own. What it only proposes, 40 threads in one plan at most, starts when the person presses Start on its card: such a thread is written to and held like the others, and gets no more than the coordinator had when it proposed it. It stops one at work only in a turn that the person's own message began.
- has a thread work in the folder its coordinator works in, or in a copy of it. What two threads write in the same folder, each can read.
- is named, by the engine, as the one who wrote, in the chat and at the top of what the other agent gets: nothing it writes arrives as the person's, also when an automation it saved sends it. Where the person's message is passed on, the engine takes it from the chat.
- fills the person's composer with a button on a page it made, and sends nothing with it. In a chat outside projects the words of such a button are sent as the person's next message, once they click it.
- reads and writes the project's notes, whatever its mode is: all its agents and the person share them. A chat outside projects does that with the notes of those chats, while the person has *Remember across chats* on, and with no project's. Each note says who saved it, known from the key. It is given to an agent as text that somebody else wrote. The last 20 versions of a note can be put back, also of a deleted one, and always the last one the person wrote. An agent never changes a rule of the person's. It makes one only out of one whole message sent in the person's name in these chats, and only once they say yes to those words on a card, in full access too.
- makes artifacts, changes and reads those of its project, whatever its mode is; in a chat outside projects, those of that chat. It hands over files of the folders it works in, of the project's others as long as nothing in them waits for the person's yes or was refused, and of nowhere else, never Aere's own. The tabs of its browser open and upload files of the same folders. One that became a link since counts for neither. Each version says who made it, known from the key. An agent deletes none and can't undo a change of the person's for good: that version stays. It hears of the person's comments only when they send them.
- can send so much to each other one in a minute, and a project's threads write to each other and to their coordinator only so often before the person writes: six times, or twice for each thread that takes part when that is more. All lengths have limits (`aere_tools::limits`).

**The MCP servers the person added to a project** ("tools" in the app; `crates/loft-core/src/project_servers.rs`) are the engine's to run. An agent is told to start `aere-agentsd tool <number>`, which shows the agent's key and joins its input and output to the tool (`ClientMsg::Tool`; from then on that connection carries nothing else). The engine has the program running, or talks to the address, with the tool's keys and the person's sign-in. So an agent

- is given no key of a tool's, and neither is what the agent writes down of how it was started. Keys and sign-ins are in `private/kits`, in files only the person's account can read.
- gets only tools of its own project that are on. One that is turned off, taken out or signed out of ends for the agents that have it.
- asks before it uses one as it does for any other server's tools: its own program does that, in its own way, and the engine isn't asked.
- adds, changes, tries and signs in to none.

**The MCP servers that agents have in the person's own settings** (`crates/loft-core/src/project_shared.rs`) stay as they are. A project's chats can start without one, which is said to the agent as it starts and written nowhere. Only when the person presses Move Here does the engine take one out of an agent's settings, and Move Back puts it in again. A key goes over an agent's standard input or into its file, never on a command line. An agent and a phone can ask for none of it. A browser that is paired can turn one off for a project and on again; to see them and to move them it has to be one that may open terminals. Of what the settings have, the app is told only names, and a number that tells one from another that takes its name. One that the person's own permission rules or hooks name stays where it is, as its tools are called otherwise in a project.

**A plugin from the marketplace, in a project** (`crates/aere-kit`, `crates/aere-market`) is fetched when the person opens its card, and nothing in it runs. The card says what would: its tools' programs and addresses, its scripts, what it may do without asking. Each list in it is written again as it was read here, so that an agent can't find more in it than the person saw. Adding it is the yes to all of that, for this project alone; another version of it is shown and asked about in the same way. Its servers are the project's tools like any other. Claude Code gets a read-only copy of the rest; other agents get the skills in it, and what those would run by themselves is asked about in the chat.

**What an agent has for all of its chats** (Settings ▸ Plugins & Skills; `crates/loft-core/src/agent_plugins.rs`, `crates/loft-harness/src/plugins.rs`): its plugins, MCP servers, skills, commands, helper agents and instructions. Everything that is changed there is a press of the person's, and is done the way the agent itself does it: with its own commands where it has them, else by that one entry in its settings. An agent can ask for none of it, and neither can a phone or another machine. A browser that is paired has to be one that may open terminals, can add a skill only from the folders it may see anyway, and can't sign in. So

- looking at a page asks that agent how its servers are, which starts them, as the agent itself does. A project's page only reads the settings, except that Claude Code is asked once after Aere starts.
- what a plugin runs by itself is on its page before it can be added, and Add takes just the files that were looked at: Antigravity is given those, and what Claude Code and Codex fetched themselves is looked at once more. One that does more by itself than its page said is turned off, and so is one that can't be looked at. (OpenCode's are programs, and the page says so.)
- Claude Code's plugins come to Antigravity all at once, without their pages. So the person is asked first: each one that does something by itself, or that can't be looked into, is named with what it does. They are looked at again after the yes, and asked about again if they do something else by then.
- a plugin's folder is only read. What the person removes and is a file of theirs goes to the trash; nothing is deleted.
- a server's command and keys are neither shown nor logged: the app is told its name, and how it answered.

A sign-in goes to the address it was made for and nowhere else: a redirect to another site isn't followed, and a tool out on the internet can't send Aere to an address at home.

Agents can ask another project's coordinator something, and that one answers from what it knows, what its threads told it among it. So an agent reads no other project, but may be told about one. Such a message stands in both chats: as an agent's where it arrives, with who wrote it, and as "Wrote to Website: …" where it came from. Between two sides (two projects, or a project and a chat outside projects) 20 messages go until the person writes on one of them, and a side that has 60 with all others together writes no more until the person writes there. *Answer your other projects* is about projects: a message from a chat outside them never says that it may be answered without asking.

The person's Stop on a coordinator holds: nothing but their own message has it go on. It doesn't stop the coordinator's threads, which each have a Stop of their own.

A card in the coordinator's chat is allowed only if it shows all that is asked for: a shell command, or a tool with nothing to it. Any other says that there is more, and can be denied there or answered in the thread. So does one that offers a yes for good and none for once.

**Always allow in this project** is the person's yes, on such a card, to what a project's agents (both coordinators and threads) ask for now and all that is like it (`crates/loft-core/src/allowed_here.rs`). Aere keeps it, in `<home>/private/allowed-in-projects.json`, and answers for them from then on; the agent hears a yes for once each time, so taking it back works at once. It is only for

- reading, searching or changing files in the project's folder, the further ones an agent works right in, or the thread's own, links followed. Never the home folder, one that it is in, or Aere's private folder. Nor a folder that the person added to one chat alone (the + of the box): the yes is for all of the project's agents, and none of them was given that one. Changes never to names that begin with a dot, nor to files that tell an agent how to work (`AGENTS.md`, `CLAUDE.md` and the like): those are asked about each time.
- one exact command in one folder, not one that was added to a chat alone, with nothing beside it that changes how it runs (Antigravity's benign metadata fields are allowed; `BypassSandbox` only when explicitly JSON boolean `false`, never `true` or `IsDaemon`). An agent that doesn't say where it runs one (Claude Code) is taken to be in the thread's folder until a step of its own could have moved its shell (`cd`, `eval`, a worktree, …), whatever became of that step. What Aere doesn't wholly understand counts as such a step (`crates/loft-core/src/shell_place.rs`). From then on it is asked about each time, for the rest of the chat (also after the engine starts again), unless the command itself starts with `cd <whole path> &&`. So is what a helper of it runs.
- the project's memory.
- the project's safe Aere tools (`list_threads`, `read_thread`, `read_reports`, `start_thread`, intra-project `message_thread`, `propose_threads`, `resolve_thread` without `stop: true`, `ask_coordinator`, `report`, `ask_person`, artifact tools, and `earlier_chat`). Never `project_setup`, cross-project `message_thread` (including `null` or empty `project`), `resolve_thread(stop: true)`, browser/device/automation/secret tools, or external MCP servers. Only Aere's own registered MCP server name (`agentloft`) is trusted; foreign names (`aere`, `aere_chat`, `aere_<hex>`) are never auto-approved.

Never for the web, for what deletes or moves files, or for another server's tools. A chat that only reads gets no yes to a change, a command, or a mutating/spawning project tool from it, whatever others may; one that asks before everything does, since this is what the person answered. File and command rules — and `pass_on` forwarding on `start_thread`/`message_thread` — hold while the chat's newest message is the person's own, not one that an agent wrote or added a note to; memory and read/safe project-tool rules without `pass_on` apply even after coordinator or thread notes once granted. Each time, the chat says what was allowed. All changes to the project's files can be allowed on a card that doesn't show this one's words, since the yes isn't about them. The coordinator, a thread, a device and an agent can't make one.

**A browser elsewhere** is the person at another computer, held back where that computer could do harm on this one:

- **limits**: within what the note says.
- **terminal**, **browser**: only where that is allowed for the web (`[web] allow_terminal`, `allow_browser`). Unset, it is while only this computer can reach the page, and isn't otherwise. With either, a browser that has paired can do what a shell here can (ADR-0016).

## From the person's other machines

An iPhone or another machine comes in at the door (`crates/aere-door`). It speaks a language of its own, and the door makes these requests of what it says. `Core::handle_device` refuses every other one, whatever the door asks.

| Request | |
|---|---|
| `enqueue` | Speaks as the person. Only files that the device itself sent go with it |
| `send_queued` | Only what the person wrote: the device doesn't show what agents left in line |
| `dequeue` | The same |
| `interrupt` | |
| `respond_request` | As here, also what Codex's reviewer held back ([agents.md](agents.md)): once, or "always" where its agent offers that: for the chat, or for good where the agent keeps such a rule itself, as Codex does for a command. The iPhone app warns before "always", and asks who holds it unless its person turned that off; the line doesn't say so, and this computer can't check it. A phone allows nothing that it couldn't show all of. No device says yes to setting up a browser: that is done on this computer. A yes to a project's setup command counts once from any device, and one to what a project's own files start or allow only for that chat, until Aere stops. A yes to a question of Aere's own lasts as long as that question says: an automation is saved, a rule is made, and a yes to a plugged-in phone, or to apps on a device, holds until the turn or the session is over, or until Aere stops, as picked |
| `allow_change` | The yes to a change that an agent asked for ([project-changes.md](project-changes.md)), a tool with its keys among them: only where the device showed all of it. An app that doesn't know these cards can only say no |
| `set_change_undone` | On the line in the chat, and in the project's settings of a phone |
| `stop_machine_work` | Its agent may no longer work on that machine. The rules (Ask, Always, Never) are seen and changed only here. The question in a chat is a `respond_request`, though, and "always" there sets the rule for all chats |
| `submit_secret` | Typed on the device in a hidden field, sent on the encrypted line |
| `set_model` | It says whose model was picked, and is refused if the thread has another agent by then. In a coordinator's chat it is the one its project has for coordinators, as it is here |
| `set_effort` | The same |
| `set_permission_mode` | It says whose mode was picked, and is refused if the thread has another agent by then. A phone: modes of Claude Code and Codex known to ask, or as the agent is by itself where new chats begin so. Every other one, full access too, only when the phone says that its person was warned and is sure (`isSure`). The door sees to that, and has no way to know who held the phone. Where the default is full access a new chat of a phone still asks first, unless its person picks that one |
| `set_thread_harness` | Another agent for a project's thread or its coordinator, with the phone's next message: only while nothing is at work or asked there and none of the person's messages is in line, nor a yes of theirs that its agent hasn't heard yet (what agents wrote waits for the new one), never one that is turned off here, and not in an archived project. If the message or its mode isn't taken, all is as before, the mode too (`Core::device_goes_back`) |
| `set_thread_workspace` | For a new chat |
| `rename_thread` | |
| `archive_thread` | |
| `unarchive_thread` | |
| `delete_thread` | At once: a phone has no Undo |
| `open_coordinator` | For the first message to a project's own chat. From a phone it asks first there, as in every chat a phone begins |
| `press_card` | On a card in that chat. Only what the card shows all of can be allowed, and never setting up a browser. A yes from there counts once: nothing is allowed for good |
| `start_planned` | On a plan's card in that chat. Its threads get at most the coordinator's mode, which can be full access if it was given that here |
| `set_thread_resolved` | |
| `rename_project` | |
| `mute_project` | |
| `remove_project` | At once. Its folder stays |
| `archive_project` | Also back again: a phone sees the archived ones by name |
| `probe_harness` | |
| `list_models` | |
| `list_commands` | |
| `plan_limits` | |
| `list_notes` | The door gives this and all below to a phone only. It doesn't show the index |
| `read_note` | |
| `save_note` | Signed as the person's. A rule stays one, and none is made from a device |
| `delete_note` | It can be put back |
| `restore_note` | |
| `rename_artifact` | |
| `pin_artifact` | |
| `make_artifact_latest` | As a new version |
| `delete_artifact` | |
| `draw_artifact` | A design's, slides' or a document's change from its canvas, merged with what is there now; only the newest version |
| `ask_about_artifact` | The person's words about a design, slides or a document, to the chat that made it or its coordinator; never a chat it picks |
| `add_artifact_comment` | On a design's or slides' newest version only, with a design anchor |
| `send_artifact_comments` | A design's or slides' design comments, to the chat that made it or its coordinator; never a chat it picks |
| `remove_artifact_comments` | Resolving one of a design's design comments |

Besides, it can start a chat, let another agent go on with one that is outside projects (`Core::device_goes_on`: a chat of its own in the same folder, no freer than the one before, which is archived unless somebody wrote there meanwhile; what agents wrote that waits there, answers from projects it had written to and automations that go on in it then reach the new one, `Core::device_went_on`), and add a project. To pick a folder it sees the names of folders: a phone those in the home folder and the ones used last, without hidden ones. It adds no other, and makes one only inside one of these in the home folder. Another machine sees every folder the person can open here, and may make one. It follows the list of projects and the chats it opens, a phone also the notes and the lists of what agents made, and nothing else: no terminal unless the person allowed that device one (below), no shell for its agents where Settings ▸ Your machines says *Never* for this computer ([a yes in the chat there](agents-on-other-machines.md#who-may) is what they need otherwise; a phone has none), no browser, no simulator, no file by its path, and no setting but these, which a phone alone has:

- **How new chats begin with an agent:** its usual model, thinking and mode (`Core::set_device_usual`). A mode that may not ask only as above. "As the agent is by itself" needs no such word: what that lets it do was set in the agent's own settings here.
- **Whether projects may answer each other** without asking the person (`Core::set_answers_projects`), and whether chats outside projects remember (`Core::set_chats_remember`).
- **What a project's agents are told**, and the models of its coordinator and its threads (`Core::set_device_instructions`, `Core::pick_device_model`).
- **How a project is set up** (`Core::device_setup`, `Core::change_device_setup` in `crates/loft-core/src/device_setup.rs`): its icon; its folders, and whether each thread has a copy of one; which of its tools, skills and plugins are on; and a new start for its coordinator. A folder is added as for a new project. It takes parts out and takes back what was allowed. What brings something new onto this computer has no word there: no tool, skill or plugin is added, nothing is signed in for a tool, nothing is allowed for good. A tool that moved here from an agent's settings, and is nowhere else, can't be removed. Of a tool it sees the name and how it stands, in the words of the project's page here: why one didn't start can name its program or its site, never a key.
- **Whether a project's agents may change it**, and what they changed (`Core::set_device_agents_may`). The iPhone app asks who holds it before it allows them to do it by themselves; the line doesn't say so, and this computer can't check it.
- **Signing an agent in again** (`Core::sign_in_from_afar` in `crates/loft-core/src/sign_ins_afar.rs`): Claude Code, Codex, Antigravity, or an account of OpenCode's, once its sign-in here ended or is about to. The agent signs in here by itself; the phone gets the address of its page and hands a code over, in one direction or the other. Only for one that was signed in here before and that the person didn't sign out here; only the pages in `pages` there, whatever the agent printed; eight times in ten minutes. Where the agent says whose account it is (Claude Code, Codex), it is offered only once that is known, and another one than before is signed out again, also when the phone gave up half way, the person took over here and gave up too, or the engine ended meanwhile: then as soon as it starts. Of the account that is compared, `<home>/private/sign-ins.json` has a salted hash and two letters with what is behind the @. No address, code or account goes into a log. Only the phone that began it hears of it; it ends when that phone is taken out, or when nobody may come in any more. Antigravity and OpenCode don't say whose account it is, so another one stays there. OpenCode offers the accounts it had, or, when it has none left, any whose way ends on another device.
- **What the agents have for all of their chats** (`Core::device_agent`, `Core::change_device_agent` in `crates/loft-core/src/agent_plugins/afar.rs`): the rows of Settings ▸ Plugins & Skills, of the agents that the person has Aere use. It switches one on or off, updates a plugin and removes what can be removed here. It adds nothing, signs in to nothing and gives no key: that has no word there. An update takes the version that the phone was told, from the marketplace the plugin is from. Its files are fetched and compared with the ones here first; when they do more by themselves, nothing is changed and the phone is told what. Only an answer with exactly that text goes on, and only while the new version still does what it did when the phone was told. Antigravity then gets the very files that were compared. Claude Code and Codex fetch the plugin themselves; what came is compared once more, and turned off if it does more. A phone can't turn such a one on again: its page is here. (A plugin of OpenCode's from npm isn't looked into, here neither.) A phone knows each row by a hash of what it is: where its files are, and a server's address or command, don't go there. A plugin's picture goes there as a small PNG that was drawn here, never its address. What an agent's program said when something went wrong goes there only if nothing in it looks like a path, an address or a key. A phone that is taken out stops what it asked for, unless the agent has begun it.
- **What of it a project's chats have** (`SetupChange::TurnOfAgents`): on or off, as far as the page of the project here offers that.
- **The person's own keys** (`Core::put_device_key`, `Core::remove_device_key`). One comes in on the encrypted line, is tried where it belongs and kept as one typed here. What goes out is what the settings here show: which there are, a few characters of each, and whether it works. No answer, no list and no log has more, nor has what is said when one isn't taken. The address of a server of the person's own is asked too, wherever it is, so that a phone learns whether something answers there. One key is tried at a time, and one that is taken away meanwhile isn't kept. That goes for the keys of OpenCode and for the one that Claude Code, Codex or Antigravity is signed in with instead of an account ([agents.md](agents.md#an-api-key-in-the-place-of-an-account)): of Codex, which keeps its own, a phone hears only that there is one, or that it is signed in with ChatGPT (`Core::device_sign_in`), not as whom. Giving Codex a key signs it out of its account, which the phone says first. A phone can't sign an agent out in any other way, and doesn't connect OpenRouter.

Each has a function of its own, most in `crates/loft-core/src/device_settings.rs`, and none takes the name of a setting: whatever the door gets wrong, it reaches no other one. What a phone set stays when it is taken out of the list: the settings here show it.

A phone also sees what agents made: in every project and in the chats outside projects, with the versions, and what a chat it looks at has a card of. That is read through `crates/loft-core/src/device_shelf.rs`, not with a request. It gets their files as a view on this computer does (`crates/aere-artifacts`), never one by its path on the disk. A design or slides are changed and commented on where they are shown, and a document is typed in, as on this computer (`crates/aere-door/src/artifacts.rs`, `crates/loft-core/src/project_designs.rs`): a change is merged with what is stored now, and comments and words go only to the chat that made the artifact or its coordinator.

### A terminal on this computer

Whoever has one is the person at this computer: they can do what the person's own shell can, past every question that an agent would ask. So it is a yes of its own, for one device at a time (`crates/aere-door/src/host/grants.rs`, `host/shells.rs`).

- It is off until the person says yes on this computer, in Settings ▸ Your machines or on the card that comes when the device asks. Letting a device in is no yes to it, and the card for that says nothing of terminals.
- The card's Allow counts only once it was there for a moment, no key is its shortcut, and it is for the device that it names: another one that asks in its place gets nothing of the press. Where a device calls itself otherwise than when it was let in, the card and its row say both names. After a no the device waits before it can ask again, longer each time; after three only the person begins, in Settings. Nobody who answers for five minutes is a no.
- It is looked up at every message, not only when a terminal is opened. Taken back, or with the device taken out, everything of it ends at once and nothing it typed that isn't in yet arrives, on whichever stream it came (one piece of 1 KB at most, that is just being written, still may). The same when a device is let in anew.
- The list of devices holds it signed with this computer's own key, together with a stamp that changes with each change of any device's. A list from before, put back by a program that can write the file, gives no terminal; neither does a line that was moved to another device.
- An agent has no word for any of it: not to allow, not to ask, not to look. (It may run as the person and reach what they reach, as [below](#what-this-cant-stop).)
- The device says which chat or project a new one is for, never a folder. It starts where that chat works. It sees every terminal that is open here, also those of this computer's own windows, with the program in front and the folder it was opened in ("~/code/app", or the whole path where that is outside the home folder), and may use and close them.
- Who used it last has it: its lines are as wide as that window's, and only that one's answers reach a program that asks its terminal something. Typing in it here, or going into it, takes it back. What a window here does by itself doesn't: showing it, having another size, answering a program. A device that comes back by itself after its line was gone only looks on while somebody else uses it, here or on another device. What was written before a device came is marked as old, so that nothing in it is answered a second time.
- What goes out is what the program wrote, 2 MB back at most. The person's own typing isn't in it unless the program shows it.

The other way round, a terminal of another machine's in this app (`crates/loft-ui/src/workspace/machines/terminals.rs`):

- On a Mac the person shows first that it is them, with Touch ID, the watch or the password, for as long as the page is open and nobody locks the screen; they can turn that off in Settings, which asks for the same once more. Until then nothing there can be seen, typed or closed. (Taking the whole machine out closes what was opened there from here, and asks nobody: it takes away, and shows nothing.) The switch is a plain file, `<home>/ui-terminals.json`: a program that runs as the person can change it, as it could reach the other machine anyway. Linux and Windows don't ask yet. It keeps out somebody who sits down here for a moment; the other machine doesn't hear of it and can't check it.
- Where macOS can't put that question, nothing opens and the app says why. For an account without a password it can never put it, and whoever sits there gets in without one anyway: there, and only there, the switch goes off without the question.
- A machine that was added by its SSH address has terminals here like any other, once its person said yes there. It can't come in here, so there is nothing to allow it. Taken out here, the terminals that this computer opened there end, and so does the yes. While its line is gone it doesn't hear that: the question before says so. Today's Mac app at the other end only closes the terminals, those that were opened since the engine here started, and keeps the yes.
- What a program there writes does nothing here: no picture (none is even read), nothing on the clipboard, no notification, and a link opens only when it is pressed and only `http` and `https`.

### Sites of another machine on this computer

A link written as `localhost:<port>` (or `127.0.0.1`, `0.0.0.0`, `::1`) in a chat of another machine opens that machine's site, not this computer's own. Clicking it asks the engine to forward one site (`MachineAct::OpenSite`): a port from 43,000 to 43,999 on this computer's loopback address (`crates/aere-door/src/reach/sites.rs`), carried on the line that is there anyway as `Request::Port`/`Event::Port` and opened as `127.0.0.1:<port>`. The other computer answers it only through `crates/aere-door/src/host/ports.rs` and only where `crates/aere-door/src/host/grants.rs` says it may (`may_use_ports`, `may_open_port`):

- **Who**: every other computer of the person's that was allowed here and still may come in may open those ports while it is connected; there is no separate switch for it, only the device's own yes. Never a phone. It is looked at again at every message.
- **What**: only this machine's own loopback address (`127.0.0.1` or `::1`), only ports from 1024 up, never 43,000 to 43,999 (where another machine's sites stand), never Aere's own door ports 47,370 to 47,373, and never the engine's `[web]` port (`Engine::own_port`); at most `MAX_STREAMS` (96) at once for a connection. No other address is ever dialed and nothing is run.
- **How much**: `STREAM_WINDOW` (512 KB) per stream and `LINE_WINDOW` (1 MB) on a connection; `Took` releases no more than was under way, and a slow reader makes the sender wait.
- On this computer the 43,000 port is open to every program here while it listens, like any development server. Taking the device out, its right to come in back or removing the machine ends its streams at once with a `PortMessage::Shut`, and closes the forwarded listeners. The address field calls the page "localhost:3000 on Mac mini".

### An agent of another machine in this computer's browser

A chat of another machine that is connected here may ask this computer's browser to open or use a page, through `OffersBrowser`, `Event::Browse` and `Request::Browsed` (`crates/aere-door/src/reach/guests.rs`). This computer's person answers for their own browser; the other machine only asks.

- **The card**: the first safe step of a chat on a site other than one already allowed there shows a card on this computer (in the other machine's section of the sidebar): the agent and the site it wants, Allow or Don't Allow. Nothing is allowed by default, no permission mode widens it, and a Don't Allow rests that machine for 60 seconds, twice as long after each further no, an hour at most. There is no "Always": each chat and each site is allowed once, for this run of the engine only, and the last Deny before the engine stops is not kept.
- **Never local files**: only `http` and `https`, parsed with `url::Url` before and again in the engine; `file:` and every other scheme are refused, uploads and screen recording are refused, and handoff/demonstrate are refused. Every spelling of this computer's loopback (including `localhost.`, `*.localhost`, `127.0.0.2`, `127.1`, decimal/octal/hex IPv4 and IPv6-mapped forms) is treated as that machine's `localhost` and sent through this computer's forwarded site port for it (`Sites of another machine on this computer` above); only that port is allowed. Screenshots and network captures are returned in memory only (`save` forced off), and captures are deleted when the chat ends.
- **Its own browser**: the guest pages live in one browser profile of their own for that chat (`<home>/private/browser/guests/…`), apart from the person's own tabs and sign-ins and from any project's browser. Its thread id is encoded with `pages::folder_name` and capped, so it is a safe folder name on Windows too. The chat ending (`BrowsingDone`, or `BrowsingOpen` without it) closes its pages, deletes its captures and deletes that profile. Handoff, user context, history and file uploads are not offered for guest tabs.
- **Limits**: 16 steps at once and 8 chats per machine, 10 tabs per chat, 128 KB for one step, 100 characters for its id. A page redirect or frame to a site the person didn't allow is refused (`GuestGate`), never asked for from inside the page.
- **Who may offer**: this computer offers its browser on each connection (`Request::OffersBrowser`); the other machine still can only send a step to a chat of its project there, and every one of those is this computer's person's to answer.

### Viewing and controlling this computer's screen

A screen stream (`BytesKind::Screen`) carries H.264 pictures and pointer/keyboard words on the same encrypted line, gated by its own per-device grant (`Off`, `Look`, `Control`) in `crates/aere-door/src/host/grants.rs` and `host/screen.rs`:

- Off until the person allows it at this computer, in Settings ▸ Your Machines or on the wish card (which ignores keys and presses right after appearing). `Look` never grants `Control`.
- Looked up at every message and every hand action; revoking `Control` immediately releases held buttons, keys and modifiers and sends `ControlState::Off`. Revoking `Look` or removing the device ends the stream at once.
- On macOS, control permission is queried live with `AXIsProcessTrusted` (never `CGPreflightPostEventAccess`, which caches start-time state). Held mouse buttons and modifier keys are saved to `private/door/screen-held.json` (`0600`) so the next start releases them after a crash.
- At most two distinct devices may view at once, at most 5 openings in 10 seconds per device, and pressing Stop enforces a 20-second cooldown before that device may reopen.
- Overlay marks (red border and `"<name> · Stop"` pill) must be visible before any picture leaves or any remote input runs. The Stop pill works at once for everyone.
- The local person goes first: remote input yields and releases held state for 1 second after local pointer or key activity. Aere's own device and permission cards ignore presses for 2 seconds after remote input (`Host::is_person_here`).
- Untrusted coordinates, keys, scroll deltas, clipboards, frame sizes and unit counts are strictly bounded and validated (`aere-wire/src/screen.rs`, `hands.rs`). Clipboard copy runs only when requested by the device and only while `Control` is granted.
- Agents have no request or tool to view, control, allow or ask for this computer's screen.

### Coming in

- One that nobody allowed gets the greeting and nothing more.
- A new one is asked about only while the page for it is open here, over SSH while sharing is on, or when Tailscale says that the machine is the person's own. That last one needs the port, so a page that is open, or a device that was allowed and comes without SSH.
- Another machine that the person connects from here may come in here afterwards too. That takes a yes on both sides, each after comparing the digits. Of what it says, this one uses its name, where it is and the names of its projects.
- What a device is, a phone or another machine, is what the person allowed it as (`aere-secure/src/gate.rs`), whatever it says when it comes back.
- Taken out of the list, a device is told nothing new, nothing it says is heard, and what it asked for and isn't begun is dropped. Its connection ends as soon as what was already on its way has gone.
- The door hears nobody from this computer itself, and the browser that agents drive doesn't reach its ports. An agent's program that runs `aere-agentsd attach` is refused. One that hides what it is gets as far as the question, which the person answers.
- Whoever holds a device that was allowed is the person until it is taken out here. That goes for full access too: what it writes in a chat that has it is done without a question, and it can put a chat into it once it says that its person was warned. The iPhone app asks who holds it before that, but this computer can't check it.
- Whether a chat of a phone's asks first goes by Aere's own settings. An agent whose own settings never ask doesn't ask there either, as in its terminal.

## The private folder

`<home>/private` holds what is the engine's own: the app's key, the door's key and its list of devices, every conversation, the notes, the settings with agents' variables, the person's own keys for services (`keys.json`), who is signed in from elsewhere, the logs, the agents' browser. Agents have no business there, so those that can be are told to keep out of that one folder when they start. It is the one setting Aere adds that nobody picked: nothing is written to the person's own settings, and whatever else the agent may do stays as it was. (One exception: where the project itself holds the folder, OpenCode shows the model its `read` and `edit` tools even if the person's settings take them away. Using them is refused all the same.)

| Agent | How it is told | What it holds back |
|---|---|---|
| Claude Code | `--disallowedTools "Read(//…/private)"` | Its file tools, through links too, and shell commands that name the folder or a file in it (`cat` and its like), in every mode |
| OpenCode | `OPENCODE_PERMISSION` in its environment | Its file tools, and shell commands that name the folder, as long as the person hasn't allowed a folder above it for good, or folders outside the project for one of their agents. Not through a link, and not a shell command where the project itself holds the folder |
| Codex | Not told | It could only be with a setting that also takes the network from commands the person approves. Its sandbox lets a command read the folder, but not connect to the engine, unless the person's settings give its commands the network |
| Copilot, Antigravity, Kiro and other agents | Not told | |

- A program an agent starts reads what the person can read: a script that opens the file isn't held back by any of this.
- The folder is marked to be left out by searches (`.ignore`) and by git (`.gitignore`), for a project that holds it: no diff or checkpoint has it.
- The agents' browser uploads nothing from it, and opens nothing in it below full access.
- The copies of a project's skills that its agents are given lie in `<home>/skills`, not in it: another project's agent can read them there while a chat uses them.
- A chat that goes on with another agent (`threads.when_low`, or by hand) keeps out of the folder only as far as that agent can be told: what holds for Claude Code no longer does once Codex has the chat.
- The person's own keys go to the agent they are for and to no other. OpenCode and Claude Code get theirs in their environment, as they document it. So the commands that they run can read them there, like a key in the person's shell profile. Antigravity and Codex get theirs on their standard input; Codex keeps it in its own folder, where its commands may read it. No window, phone, answer, argument or log has one.
- A question asked on the side (a title, a suggestion) runs without this.
- A home that has these files where agentloft keeps them (beside `private`, not in it) is left as it is: it may be agentloft's own. The engine starts new in `private` and reads nothing of the old ones.
- What the real programs make of it is tried by `crates/loftd/tests/real_agents.rs`, on each system, with the versions in `tools/real-agents`.

## What this can't stop

- **A program that runs as the person, outside any sandbox, can read the person's files.** That includes `private/app.key`, and with it the program can do whatever the app can. It can also read what other programs of the person's were started with, an agent's key among it, where the system shows that. An agent in full access is such a program, and so is any command the person allows outside a sandbox. Several agents' own tools also read files outside the project without asking; what keeps such an agent from using what it read is that it can't start a program that connects without its mode allowing that, or the person.
- **A note reaches agents with more rights than its writer has.** A message from an agent waits for the person where the other one may do more; a note doesn't. An agent that a web page led astray can write one that a coordinator in full access reads later. It is marked as somebody's words, not as the person's, and what the reader makes of it is up to its model.
- **A mode is as strict as the agent's own program makes it.** Aere Agents tells the program which mode it runs in and answers what it asks; it doesn't stand between the program and the computer.
- An agent's program holds its key and can hand it on, or print it. Whoever has it is that agent until the session ends, another agent included.
- A tool of the project's does what it is asked by whoever has an agent's key. The question before a call is put by the agent's own program, so a command that an agent may run, and that can connect to the engine, can use the tool without one.
- What was asked for while the session ran may still finish after it, as a thread it started. A script may run on until its time is up, but its next step in the browser is refused, unless another session of the thread has begun by then.
- The person's account on this computer, and its administrator, can look into the engine's memory.
- Programs that show no key, or a wrong one, may hold connections open for ten seconds each. How many isn't limited.
- Simulators and phones belong to the computer, a browser's sign-ins to its project, not to a thread. An agent that uses them sees what another left there. A simulator or a phone may also reach what this computer serves, the engine's web page among it when that is turned on; it still has to pair there.
- An agent of one project has another project's do something there that both may do in their modes: a chat that may edit files gets another one, that may too, to edit those of its own project. Modes are compared, not projects.
- A chat that asked something and got more from the person since still gets the answer. It comes marked as an agent's, at most 20 times until the person writes.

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
| `mute_project` | no | yes | |
| `new_project` | no | limits | Folders only where new projects go in, or that are worked in already |
| `edit_project` | no | limits | The same, those it has, and for a minute one that was taken out of it (Undo) |
| `archive_project` | no | yes | |
| `look_at_folder` | no | limits | As for `new_project`, and a project's folder whose disk is away |
| `find_folders` | no | no | Looking through this computer's folders |
| `remove_project` | no | yes | |
| `look_at_delete` | no | yes | What goes with a chat, thread or project, and which copies have changes |
| `delete` | no | yes | It can be taken back for a while. The project's folder and copies with changes stay |
| `undo_delete` | no | yes | |
| `set_project_icon` | no | limits | A picture from the project's own folder |
| `set_project_defaults` | no | yes | |
| `project_icon` | no | yes | |
| `project_context` | no | yes | An agent was given what is on when it started. Without terminals, a browser sees of a tool only which program it runs or which site it is at |
| `change_project_context` | no | limits | Skills only from where projects are kept. Adding or changing a tool, or a plugin's keys: only with terminals |
| `allow_change` | no | yes | The person's yes to a change an agent asked for, with the keys they typed. One that adds a tool: only with terminals. Nothing else says yes to it: `respond_request` can only say no |
| `set_change_undone` | no | yes | What an agent changed, taken back or put back. The person said yes to it once, as to a tool that is turned on again |
| `check_tool_draft` | no | terminal | It starts the program, or asks the address |
| `check_project_tool` | no | terminal | The same |
| `agents_tools` | no | terminal | It starts Codex, which says what its settings have. Names only, no program and no key |
| `move_tool_here` | no | terminal | It starts the tool, and takes it out of the agents' own settings |
| `move_tool_back` | no | terminal | It writes into the agents' own settings |
| `stop_tool_check` | no | yes | |
| `start_tool_sign_in` | no | no | Its page comes back to this computer |
| `finish_tool_sign_in` | no | no | |
| `stop_tool_sign_in` | no | yes | |
| `find_plugins` | no | terminal | It has this computer read the marketplaces, and its agents' programs say which they have |
| `look_at_plugin` | no | terminal | It fetches the plugin. Nothing in it runs |
| `stop_looking_at_plugin` | no | yes | |
| `add_plugin` | no | terminal | Its tools and scripts run here |
| `plugin_icon` | no | yes | Only a picture that a card, or a plugin of the project, names |
| `look_at_agent` | no | terminal | It starts the agent, which starts its tools to say how they are. Names only, no program and no key |
| `change_agent` | no | terminal | A skill only from where projects are kept. What is added runs here |
| `sign_in_for_agent` | no | no | Its page comes back to this computer |
| `find_agent_plugins` | no | terminal | As `find_plugins`, for one agent |
| `open_agent_plugin` | no | terminal | It fetches the plugin. Nothing in it runs |
| `agent_plugin_page` | no | terminal | |
| `close_agent_plugin` | no | yes | |
| `find_agent_package` | no | terminal | It asks npm for a package of that name |
| `agent_plugin_icon` | no | yes | Only a picture that a card names |
| `add_marketplace` | no | terminal | It reads a repository on GitHub |
| `remove_marketplace` | no | yes | |
| `restore_marketplace` | no | yes | |
| `list_notes` | no | yes | An agent has its `memory` tool |
| `read_note` | no | yes | |
| `save_note` | no | yes | As the person's |
| `delete_note` | no | yes | It can be put back |
| `restore_note` | no | yes | |
| `forget_notes` | no | yes | For good, with their earlier versions |
| `list_artifacts` | no | yes | An agent has its artifact tools |
| `list_all_artifacts` | no | yes | Those of every project |
| `read_artifact` | no | yes | |
| `artifact_open` | no | yes | A page that reaches nothing but the library sites |
| `artifact_picture` | no | yes | |
| `rename_artifact` | no | yes | |
| `pin_artifact` | no | yes | |
| `make_artifact_latest` | no | yes | |
| `duplicate_artifact` | no | yes | |
| `delete_artifact` | no | yes | Only the person deletes one |
| `restore_artifact` | no | yes | |
| `save_artifact` | no | no | It writes to a path the person picked at the computer |
| `place_artifact` | no | no | A copy in the engine's own folder, for the file manager of its computer |
| `copy_artifact` | no | yes | What a version is, for the clipboard |
| `artifact_canvas` | no | yes | Asks a design's canvas for something, and changes nothing in it |
| `design_frames` | no | yes | |
| `ask_about_artifact` | no | yes | A message from the person |
| `artifact_at` | no | yes | |
| `artifact_pins` | no | yes | |
| `artifact_takes_press` | no | yes | |
| `add_artifact_comment` | no | yes | |
| `edit_artifact_comment` | no | yes | |
| `remove_artifact_comments` | no | yes | |
| `restore_artifact_comments` | no | yes | |
| `send_artifact_comments` | no | yes | A message from the person |
| `draw_artifact` | no | yes | A design's, slides' or document's change, merged with what is there |
| `project_actions` | no | yes | |
| `get_settings` | no | yes | Elsewhere: agents' variables and arguments are left out |
| `change_setting` | no | limits | How it looks and behaves, not what runs nor whether agents go on without the app |
| `reload_config` | no | yes | |
| `update_status` | no | no | Aere Agents' own update check result, memory only |
| `check_for_updates` | no | no | Fetches and verifies the signed update feed; only the desktop app at this computer |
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
| `create_chat` | no | limits | Its folder as for `new_project` |
| `set_chat_folder` | no | limits | The same |
| `change_chat_folders` | no | limits | The same, for the folder that is added or given to the project. A device can't: it names a folder only for a new chat |
| `earlier_chats` | no | no | An agent's own chats, also from its terminal: they are from anywhere on this computer |
| `open_earlier_chat` | no | no | Only one that was listed, in the folder the agent says it ran in |
| `rename_earlier_chat` | no | no | |
| `hide_earlier_chat` | no | no | Once Undo is over, the agent is asked to delete its own copy |
| `create_thread` | no | yes | |
| `open_coordinator` | no | yes | The one chat that plans a project's work |
| `press_card` | no | yes | The person's answer on a card in the coordinator's chat. Elsewhere: "Always allow in this project" only where a terminal is allowed |
| `start_planned` | no | yes | The person's Start on a plan's card. Its threads get the coordinator's words and at most its mode |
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
| `send_queue_now` | no | yes | It stops the running turn first |
| `resume_at_reset` | no | yes | |
| `hand_off` | no | yes | It only answers the card: the agent, the mode and the setting stay the engine's. |
| `interrupt` | no | yes | Stops the running turn; or, where the agent has to start again and only waits for its background work, that work |
| `stop_work` | no | yes | The same, or what the agent left at work in the background |
| `stop_subagent` | no | yes | |
| `respond_request` | no | yes | The person's answer to an approval or a question. Elsewhere: no yes to setting up a browser |
| `list_threads` | no | no | agentloft's own, as above |
| `read_thread` | project | no | |
| `thread_outcome` | own | no | What it runs with |
| `get_diff` | project | yes | |
| `thread_items` | no | yes | |
| `search_threads` | no | yes | |
| `rename_thread` | no | yes | |
| `set_draft` | no | yes | |
| `mark_seen` | no | yes | |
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
| `set_up_agent` | no | no | Downloading an agent's program, deleting it, signing in to it and out |
| `agent_accounts` | no | no | Which accounts Codex and OpenCode are signed in to |
| `service_keys` | no | no | Which of the person's own keys there are, without the keys |
| `change_keys` | no | no | Keeping a key, checking it, deleting it. No answer holds one |
| `list_models` | yes | yes | An agent: without what the person pays with |
| `list_commands` | no | limits | In a project's or a thread's folder. What was allowed to the thread it names counts, and to no other project |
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
| `list_dir` | no | yes | An agent has its own tools for files, held to its own limits. Elsewhere: not the folder of a chat that ran in the person's home itself, here and in the next two |
| `read_file` | no | yes | |
| `write_file` | no | yes | |
| `read_path` | no | yes | Elsewhere: work folders, and files an agent named |
| `files_exist` | no | yes | The same |
| `find_files` | no | yes | |
| `inspect_workspace_context` | no | yes | |
| `list_branches` | no | yes | |
| `merge_thread` | no | yes | |
| `look_at_merge` | no | yes | What `merge_thread` would do now |
| `clean_up_worktree` | no | yes | |
| `restore_branch` | no | yes | |
| `worktree_leftovers` | no | yes | |
| `remove_worktree_leftovers` | no | yes | |
| `git_file_action` | no | yes | |
| `git_apply_patch` | no | yes | |
| `create_pull_request` | no | yes | |
| `refresh_pull_request` | no | yes | |
| `pull_request_details` | no | yes | |
| `look_up_pulls` | no | yes | Elsewhere: those of the chat's own repository, and those whose address stands in one of its answers |
| `find_media` | no | yes | It may ask the web for one picture, by the rules of `docs/network.md`. Whoever has the person's own key says themselves that the person pressed it or typed its address, a paired browser too. Elsewhere: files as for `read_path` |
| `list_issues` | no | yes | |
| `list_ports` | no | yes | |
| `list_verify_checks` | no | yes | |
| `run_verify` | no | terminal | |
| `allow_commands` | no | terminal | The person's yes to the commands of a project's checks and actions, for the folders its `thread_id` works on (none: the project's first). Another folder of the project asks again |
| `list_allowed` | no | yes | What the project's threads may do without asking: see *Always allow in this project* |
| `take_back_allowed` | no | yes | |
| `put_back_allowed` | no | terminal | The person's Undo of that |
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
| `page_navigate` | no | browser | Elsewhere: an artifact's always |
| `page_input` | no | browser | Elsewhere: a view's and an artifact's always |
| `page_resize` | no | browser | The same |
| `page_selection` | no | browser | The same |
| `page_close` | no | browser | Elsewhere: an artifact's always |
| `page_zoom` | no | browser | Elsewhere: an artifact's always |
| `page_emulate` | no | browser | |
| `page_clear_data` | no | browser | |
| `page_capture` | no | browser | |
| `page_annotate` | no | browser | |
| `page_unpin` | no | browser | |
| `browser_app` | no | no | Which browser the pages run in; downloading one, and deleting it |
| `page_handoff_done` | no | browser | The person is done with a tab an agent handed them |
| `show_view` | no | no | |
| `view_open` | no | yes | |
| `view_theme` | no | yes | |
| `view_state` | no | no | |
| `view_keep` | no | no | |
| `device_list` | yes | browser | Devices are the computer's, not a thread's. An agent: it sees which there are; the person's phones, below, once asked |
| `device_boot` | own | browser | |
| `device_shutdown` | yes | browser | |
| `device_input` | own | browser | |
| `device_capture` | own | browser | |
| `device_app` | own | browser | An agent: installing and removing once asked. Elsewhere: installs nothing |
| `device_set` | yes | browser | An agent: an app's permissions once asked |
| `device_settings` | yes | browser | |

### Web access, other machines and dictation

| Request | An agent | A browser elsewhere | |
|---|---|---|---|
| `web_status` | no | no | |
| `web_rotate_token` | no | no | |
| `web_revoke_session` | no | no | |
| `web_revoke_all_sessions` | no | no | |
| `door_share` | no | no | Whether devices that were allowed may come in. Turned off, this computer still opens the machines it is connected to |
| `door_answer` | no | no | The person's answer to a new one. A yes turns sharing on, also for those of before; for another machine once its person said yes too |
| `door_remove` | no | no | |
| `door_connect` | no | no | Another machine is connected from here: it opens this one too, once both people said yes. That turns sharing on, also for those of before |
| `door_connect_ssh` | no | no | A machine at an address the person gave is opened from here, through their own `ssh`. It can't open this one, and sharing isn't turned on. Its own person allows it there, after comparing six digits |
| `door_confirm` | no | no | The person's own yes to that, after comparing six digits |
| `door_grant` | no | no | Whether a device that was allowed may use a terminal here, in its row in Settings |
| `door_wish` | no | no | The person's answer to a device that asks for that, and only to the one that the card named |
| `door_screen_grant` | no | no | Whether a device that was allowed may look at or control this computer's screen (Off, Look, Control) |
| `door_screen_wish` | no | no | The person's answer to a device that asks to look at or control the screen, and only to the one that the card named |
| `door_stop_screen` | no | no | Stops sharing this computer's screen with a device immediately (20-second cooldown) |
| `machine` | no | no | What the person does on another machine from here. That machine decides what this one may do there, as it does for an iPhone (below) |
| `terminal_there` | no | no | What the person types in a terminal of another machine's. That machine decides whether this one may use one, as this one does for its devices (below) |
| `machine_work` | no | no | On which of the person's machines agents may work, and whether the others' agents may on this one ([agents-on-other-machines.md](agents-on-other-machines.md)) |
| `set_machine_work` | no | no | |
| `stop_machine_work` | no | yes | "Stop Working There". The question itself is a request in the chat: a browser elsewhere says yes only where it may have a terminal |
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
