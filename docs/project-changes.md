# Agents set up their own project

An agent that misses a tool, a skill, other instructions or other models in its project asks for them. The person sees the whole change on a card, says yes or no, and can undo it later. The agent goes on by itself with what is new. The Mac app's spec is `docs/features/project-changes.md` in sskarz/aere-browser; the wire is the same.

## For the person

- **The card** stands over the message box: "Add Parcels to Shop?" with what it is. A tool shows the command it runs or its address, and a field for each key it needs. A skill shows all of its text, instructions show the lines that go and come, models show old and new. The message box stays, and the card never takes the keyboard. Of all keys only Return in one of its fields says yes, once none is empty.
- **The line** in the chat afterwards says "Parcels added to Shop", with **Undo**. Undone, it says "Parcels removed".
- **Settings of the project ▸ Allowed ▸ Agents may change this project**: *Ask me* (from the start), *By themselves*, *Never*. Under it stands what agents changed, the newest first, each with Undo or Put Back.
- **The person's iPhone and other machines** show the same card, line and list. A card that can't show all of it there (longer than 60,000 characters, or something its app doesn't know) has only the no.

## For the agent

One tool, `project_setup {kind, with}` (`crates/aere-tools`), for the coordinator and threads alike. Every request of every chat in a project carries its definition, so that only names the kinds: about 123 tokens, the same bytes as the Mac app's (`recorded/tools`). What `with` takes is in its answers, to a call without arguments and to one that got it wrong. A project set to *Never* doesn't offer it to chats that start, and a chat that still knows it is refused.

| `kind` | `with` |
| --- | --- |
| none | Nothing. It says which tools, skills, models and instructions there are, whether the person is asked, and what each kind takes. Never what a tool runs, or what it said when it failed: a person may have put a key there |
| `tool` | `name`, `run`, `keys`: asks for a tool server. `keys` are only names |
| `skill` | `name`, `description`, `text`: asks for a skill of one SKILL.md |
| `instructions` | `text`, and any of the models' for both on one card |
| `models` | any of `coordinator`, `threads`, `threads_agent` |

Its answers say what is so and leave to the agent what it does next. The one rule in them: never ask for a key in the chat.

The question holds no turn, like `ask_person`'s: the agent hears the answer as its next message (`MessageFrom::Change`), which the chat doesn't show, since the line says it already. An agent reads its tools, skills and instructions only when its program starts. So before that message its program ends and starts again with the same conversation, unless something of its runs in the background; then it has them from its next start on.

## Rules

- **Only `Request::AllowChange` says yes**, with exactly the keys the change names, and only a card that shows all of it sends that. Every other answer to the request, whoever gives it, can only say no. Who may send it: [who-may.md](who-may.md). An agent may not.
- **A yes is to the command, not to what a file it names says later**, as for a project's checks: an agent that may write that file can change what the tool does.
- **"By themselves" is for skills, instructions and models. A tool always asks.** The engine runs it, outside the agent's own sandbox and permissions, and in every chat of the project. A skill with commands that Claude Code runs as it reads it (``!`…` ``) asks too, wherever in its file they stand, and so does one that could make such a mark of its arguments. After five changes in a row that nobody was asked about, the next one asks, until the person writes in the project again: each change gives its agent another turn.
- **"By themselves" goes for every chat of the project, in whatever mode it is.** Instructions, skills and models are read by the others too, so a chat that may do little can tell one that may do more what to do. The project's notes are no different. Who doesn't want that leaves it at *Ask me*.
- **Keys are typed on the card** and go into the project's own `keys.json`, as those of any tool do. They are never in the chat, in `changes.json`, in a log, or in what the agent is told.
- **An agent never changes its permission mode, nor this setting.** The tool has no word for either.
- **What the card shows is what is done.** Text with characters that don't show is refused. What changed while the card waited (the instructions, a model, the coordinator's agent, a skill of that name) is left alone: then nothing is made, and the agent hears so.
- **A skill's front matter is only a name and a description**, written by `aere-kit`, so a skill can't bring along what an agent may do unasked. Names of Aere's own skills are refused.
- **A tool is started once before it is added.** One that doesn't answer isn't added, and the agent hears why. One that wants a sign-in is added, and the person signs in to it in the project's settings.
- **Undo takes back only what the agent did.** What somebody changed since stays: instructions, a model, a tool's name, address or which keys it needs, a skill's text. A key that was typed anew goes with its tool. An agent that runs keeps an undone tool until it starts next.
- **An archived project** isn't changed, and nothing in it is put back. Undo works.
- **A browser without terminals** adds no tool: it can't say yes to one, nor put a change back.

## Where things are

`<home>/private/kits/<project>/changes.json`, readable by the person's account alone: the setting, and the last 60 changes with what it takes to undo them. It goes with the project. A change is written down before it is begun. The agent is told before it is written down as over. The next engine finds one that was cut off: what is there was made, the rest wasn't, and the agent is told. It isn't made a second time, since the key the person typed is gone.

A tool that was taken away can be put back with its keys and its sign-in for two minutes, and only the last one, as after Remove. Later, Put Back brings it back switched off, and says that its key has to be typed again, or that it needs its sign-in again.

| | |
| --- | --- |
| `loft-protocol/src/project_change.rs` | the change itself, its words, the lines of a text that go and come |
| `loft-core/src/project_changes.rs` | whether to ask, make, undo, put back |
| `aere-kit/src/changes.rs` | `changes.json` |
| `aere-wire/src/change.rs`, `aere-door/src/asks.rs` | the same for the iPhone and other machines |
| `loft-ui/src/ask/change.rs` | the card, for a chat here and on another machine |
| `loft-ui/src/project/changes.rs` | the line, and the project's settings |

## Not there

- Changing or removing a tool or skill that is there, and plugins from the marketplace: an agent says what it would do, and the person does it.
- Chats outside projects: what they have is the agent's own, and Aere doesn't change an agent's settings.
