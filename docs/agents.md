# What Aere does to an agent

As little as it can: an agent works in Aere as it does in its own terminal, with another window around it. Read this before a change to `crates/loft-harness*` or `loft-core/src/thread.rs`.

## What every agent gets

- The person's own environment, the way their login shell sets it up, and the folder of the thread.
- Aere's tools, as one MCP server named `agentloft`. The notes that say when to use them come with the server, not with the prompt.
- The model, the effort and the mode the person picked. Nothing is sent for one they didn't pick.
- What the person wrote. Aere adds words of its own only when something changed under the agent that it can't know: files were put back, the worktree is a new one or its setup failed or was refused, the conversation comes from another agent. "Continue where you left off." it says in two cases: after a usage limit, if the person asked for that (`threads.resume_at_reset`), and to an agent that takes over from one that was cut off.

## What only happens when the person turns it on

| Setting | What it does |
| --- | --- |
| `threads.compact_when_idle` | Compacts a conversation that sat idle before the next message |
| `threads.suggest_next` | Asks the agent for a likely next message after each turn |
| `titles.generate` | Asks an agent for a title. Without it a thread has the agent's own title, or its first message's first line |
| `threads.codex_note` | A standing note to Codex about Aere's tools. Codex keeps the MCP server's notes from its model. The note takes the place of the person's own `developer_instructions`, which is why it is off |

Claude Code isn't started with `--allow-dangerously-skip-permissions`. It takes full access only from its start, so picking that mode starts it again with the same conversation.

Claude Code names a conversation only when its app asks (`generate_session_title`, what its own apps send). Aere asks once, with the first message.

A model or mode picked before a Codex goal or review goes to Codex first (`thread/settings/update`): those start turns that carry neither. Codex keeps the last mode it was given, so when the person takes a picked one back, Aere asks Codex for its own (`thread/start` with `ephemeral`, a thread nobody uses) and gives it that.

## When an agent is ended

An agent with nothing to do is ended after `[harness.*] idle_timeout_minutes` (10; 0 is never) and comes back with the next message, in the same conversation. It has something to do while

- a turn runs, or a question waits for the person;
- something runs in the background: commands, subagents;
- it holds something that would end with it: a job it scheduled, a goal it works toward, a command it left running (`HarnessEvent::Holds`).

Changing the agent, or a setting it takes only from its start, ends it at once all the same; the thread then says what was lost. An ended agent has forgotten what was allowed "for this session" and asks again. Only what was allowed for its browser (a site) and for a phone or simulator stays allowed: that is kept with the thread, until the engine stops (ADR-0017 §11, ADR-0020) or another agent takes the thread over.

One that can't open a conversation again in a new process isn't ended (`HarnessEvent::CannotResume`).

## The agents

| Agent | How it is run | A message into the running turn | Its own title |
| --- | --- | --- | --- |
| Claude Code | `claude`, stream-json | yes | when asked, once |
| Codex | `codex app-server` | `turn/steer` | when a person names the thread in Codex |
| OpenCode | `opencode acp` | `_session/steering` | `session_info_update` |
| Antigravity | `agy acp` | a second `session/prompt` | `session_info_update` |
| Kiro | `kiro-cli acp` | `_session/steer` | `session_info_update` |
| GitHub Copilot | `copilot --acp --stdio` | `_session/steering` | `session_info_update` |

A thread takes the agent's title until the person names it or the engine is started again.

Copilot was tried only up to its sign-in (1.0.129), without an account. Everything after that is tested with a stand-in.

The Mac app's `AgentAdapterCopies` has no counterpart here: it looks after copies of the connector Claude Code needs there, and this engine runs `claude` itself.
