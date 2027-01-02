# Agents work on the person's other machines

An agent in a chat works on another machine that the person connected, with plain `ssh`: `aere-ssh mac-mini "npm test"`. Remote login stays off, no port opens, there is no new tool, and nothing of the person's own `ssh` or of an agent's settings is changed. The person says yes once in each chat. The Mac app's spec is `docs/features/agents-on-other-machines.md` in sskarz/aere-browser; what goes over the line between two machines is the same, so a Mac with that app and one with this app work together. (That app leaves out machines that say they run Linux.)

## For the person

- **The question** in the chat, at the first command: "Let this chat work on Mac mini?", with the command. *Deny*, *Always allow*, *Allow in this chat*. It comes in every mode, full access too, and on an iPhone and the person's other machines as well.
- **The mark** in the chat's header from then on: the machine's picture and name (`crates/loft-ui/src/workspace/works_on.rs`). A press: *Stop Working There*.
- **The steps** say where: "Ran the tests on mac-mini" (`crates/aere-steps/src/place.rs`).
- **Settings ▸ Your machines ▸ Agents may work on:** this computer (for the agents of the others) and each other machine: *Ask in each chat*, *Always*, *Never*.

## For the agent

One line at the end of its instructions (`Core::machines_line`), only while there is such a machine: which there are, and how a command looks. It stays the same while one is away. Two agents don't show their model that line by themselves. Antigravity shows only what skills there are, so it gets one (`crates/aere-tools/skills/aere-ssh.md`), which goes with the last such machine. Codex has the line in its own instructions, with where its commands run (`Core::codex_machines`), and with the words by which it asks for a run outside its sandbox (`CODEX_SANDBOX`), the one thing here that is a harness's own: with a skill instead, its small model took this computer for the other one. In a conversation that goes on, Codex (0.180.0) heeds changed instructions only once it shortens that, so a chat that began before a machine was connected is told of it beside the person's next message, as a developer's words (`TurnInput::beside`, Codex's `thread/inject_items`). It hears again only when the machines' names change, or when Codex shortened the conversation, which drops such words, and the instructions it runs with are older than the machine. Where Codex never asks (approval `never`) it refuses a command that asks to leave its sandbox: with full access there is none to leave, and with a sandbox no command gets to another machine.

What goes wrong stands on `ssh`'s own error output, as it is: no answer yet, a no, not connected, a sandbox that keeps the command from the engine's socket. After a no, or 90 seconds without an answer, `ssh` ends; an answer that comes later reaches the agent as a message from Aere. A name that isn't known is answered with those that are.

## Who may

1. It is a whole shell, as the person's account there, past the questions that machine's own agents would ask. The question says so. Nothing walls it in there: what it runs is the person's, so it can reach whatever a program of the person's can there, the app included.
2. *Never* on either machine wins, then *Always* on either, else the chat asks (`aere_wire::WorkRule::both`). A no in a chat, or *Stop Working There*, counts more than an *Always*: that chat asks the next time. An *Always* answers the questions that other chats have open. The machine that is worked on looks at its own setting at every message: changed to *Never*, what runs there ends at once. (What a finished command left running, with `nohup` say, stays, as after any `ssh`.)
3. The rules are in `<home>/private/machine-work.json`, which agents can't write. A file that can't be read counts as *Never*. A yes for one chat is only in memory: it goes with the engine, with *Stop Working There*, when the chat is put away and when another agent goes on in it. A no stays with the chat when another agent goes on. A machine that was taken out and is connected again starts at *Ask in each chat*, unless it was *Never*.
4. The question is asked where the chat is. The machine that is worked on asks nothing itself: it trusts a connected machine to ask. (A terminal there has a yes of its own, given on that machine; this has none, only the setting.) *Never* is for one that shouldn't.
5. Whose chat asks is known by the key the engine gave its agent (`docs/who-may.md`). What came in by this way is given none, so it isn't offered a third machine. That is no wall, see 1.
6. No agent answers the question, sees or changes the rules.

## How it works

`aere-ssh` in the folder that is first on agents' `PATH` is two lines: the system's `ssh` with a file of ours (`crates/aere-ssh/src/files.rs`), whose `ProxyCommand` is `aere-agentsd machine <id>` (`crates/loftd/src/machine.rs`). That shows its key to the engine, the engine asks (`crates/loft-core/src/machine_work.rs`), and the door opens a stream on the encrypted line the two machines have anyway (`crates/aere-door`). There the engine starts the system's `sshd -i` for this one connection, as the person, with a file and keys made for it (`aere_ssh::Session`) in `<home>/private/ssh`, which agents that can be kept out of it can't write: whoever could swap the keys as a connection starts would be let in. Forwarding is off. `scp -S aere-ssh`, `rsync -e aere-ssh` and `GIT_SSH=aere-ssh` go the same way.

A name stays a machine's own as long as the engine runs: an agent that still knows it mustn't end up on another one.

Not on Windows, neither way. A Linux machine needs OpenSSH's server program (`openssh-server`); it doesn't have to run.

## Tests

- `cargo test -p aere-ssh`: the real `ssh`, `sshd`, `scp`, `rsync` and `git`.
- `cargo test -p loft-core --lib machine_work`: who may, with stand-ins.
- `cargo test -p loftd --test machines`: two engines, the real `ssh` and `sshd` between them, Stop and Never.

Not tried: two real computers, real agents (the Mac app's were), and `sshd` started by this app on a Mac.
