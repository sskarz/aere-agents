# What Aere does to an agent

As little as it can: an agent works in Aere as it does in its own terminal, with another window around it. Read this before a change to `crates/loft-harness*` or `loft-core/src/thread.rs`.

## What every agent gets

- The person's own environment, the way their login shell sets it up, and the folder of the thread.
- Aere's tools, as one MCP server named `agentloft`. The notes that say when to use them come with the server, not with the prompt.
- Aere's skills (`aere-projects`, `aere-artifacts`, `aere-memory`), as files in the agent's own folder for skills, if the app is the installed one. An agent finds them there like the person's own, in its terminal too, and reads one when it needs it.
- The model and the effort the person picked. Nothing is sent for one they didn't pick.
- The mode, see below.
- What the person wrote. Aere adds words of its own only when something changed under the agent that it can't know: files were put back, the worktree is a new one or its setup failed or was refused, the conversation comes from another agent. "Continue where you left off." it says in two cases: after a usage limit, if the person asked for that (`threads.resume_at_reset`), and to an agent that takes over from one that was cut off.

## What only happens when the person turns it on

| Setting | What it does |
| --- | --- |
| `threads.compact_when_idle` | Compacts a conversation that sat idle before the next message |
| `threads.suggest_next` | Asks the agent for a likely next message after each turn |
| `titles.generate` | Asks an agent for a title. Without it a thread has the agent's own title, or its first message's first line |
| `threads.codex_note` | A standing note to Codex in a project, about its part there and Aere's tools for it. Codex keeps the MCP server's notes from its model. It goes ahead of the person's own `developer_instructions`. One line Codex gets whatever this says: which other machines agents may work on, while there is one ([agents-on-other-machines.md](agents-on-other-machines.md)) |

## Modes

Which modes there are is read from the agent, never written into the code: `claude --help`, Codex's `permissionProfile/list`, an ACP agent's `configOptions` or `modes`. The menu under the message (`loft-ui/src/mode_menu.rs`) shows those, by the agent's own names, and a picked one goes back to the agent by its own id (`Thread::mode_id`). The same menu makes the mode that is on the one new chats with that agent start in (`default_permission_mode`), if it is known how much it allows.

Codex's profiles have no names for people, so the three it brings along are called as in its own `/permissions`: Read only, Auto (Codex: "Approve for me") and Full access. Its fourth, "Ask for approval", is the profile of Auto with the person in the place of Codex's reviewer, so it has an id of ours (`:workspace/ask`) that never reaches Codex.

What Aere does know is how much the modes with a usual name allow (`ModeInfo::level`, `loft-harness/src/modes.rs`). The limits on what an agent may give to others go by that, and so does what is set for all agents: a new thread's default, an automation's mode, a mode an agent names for a thread it starts. For an agent that asks, a mode nobody knows counts as the least there is; for a thread it wants to have something done in, as the most (`Thread::mode_unsure`, kept with the thread). Of an agent the person added (`[[harness.acp]]`) a name says only the least its mode allows. None of Kiro's modes is known, and of OpenCode's only that `build` asks at least before some things: their modes are agents, also the person's own, and what those may do is in their settings.

New threads start in the agent's own Auto. One that has none starts in the mode for accepted edits, and one without that stays as it is by itself (OpenCode does). Nobody picked that one, so it holds nothing back (`Thread::mode_open`), even if the agent won't switch to it, but the thread shows the mode the agent says it is in, not the one that was hoped for (`HarnessEvent::InMode`). `default_permission_mode = "harness-default"` leaves every agent as it is by itself.

A picked mode is the least that holds. An agent gets no message while it isn't in it: it refused, no longer has it, or none of its modes is known to allow no more than the picked level. The thread says so, and the person picks another. It goes on by itself only in one that allows less, or in the agent's own when full access was picked, and shows that one. Claude Code says what it is in with its first answer, so the first message waits for that, and later when it changes (`permissionMode`): in one that allows more it gets nothing. An ACP agent that leaves the picked mode by itself is put back into it once with each message; if it leaves it again, nothing goes out until the person picks. One that keeps changing its list of modes is followed five times with a message.

An agent that goes on for another one (picked by hand in a chat that has begun, or because the one before runs low) gets a mode by how much it allows, never by the other's name for it, and never more than the other had. It is a picked mode then, also where nobody had picked one: an agent that has none for it (OpenCode), or that refuses it, keeps the chat and gets no message until the person has picked; then it goes on (`HarnessEvent::NeedsMode`). Without a question only Claude Code and Codex are taken, the two that were seen to ask in such a mode, unless the chat has full access. Going back before the new one has worked brings back what was there. So does a new one that can't begin where a limit had stopped the old one, or that is stopped before it has begun, also by the engine's own end: what was there is kept with the thread (`Thread::left`, `loft-core/src/thread/low_usage.rs`). As the old one may go on alone at the reset, it then gets the lower of its old mode and the one picked since. A fork to another agent is held in the same way to how much the first one's mode allows (`Core::level_there`).

An iPhone lists the same modes. It gets a chat only into those known to ask, and into the agent's own where new chats begin so ([who-may.md](who-may.md)). Known to ask are only modes of Claude Code and Codex (`HarnessId::is_seen_to_ask`): of the others' nobody here has seen more than the names. Add an agent there once somebody has seen it ask.

A running turn takes no message while its agent is being put into another mode. Codex takes a mode with the next turn only: a message written into a turn that may do more than the mode picked since waits for the next one. Which mode a turn is in follows from what Codex was sent and has answered, also for the turns it begins by itself.

The person's own profiles go to Codex by their id. Its own three go as a sandbox (`sandboxPolicy`), since Codex takes such an id for the whole of what holds: it drops what a profile of the person's denies, and the network and folders of `[sandbox_workspace_write]`. So Aere reads the person's settings before it opens a conversation (`config/read`). The table goes with the work in a folder as it is, without the network and the folders where their organization doesn't allow those. A new conversation opens in the profile they name, and Codex keeps what that denies (`deny`, nothing else of it) closed under a sandbox. After full access it no longer does, so before the next turn it is put into the person's own once more, and at once into the picked mode (`thread/settings/update`, twice). If Codex doesn't know that name the settings are read again, and if they still name the same one, a message fails with its reason; a goal under way goes on in the picked mode, and the chat says that what the profile denies may not be blocked. It says so too where their organization doesn't allow the profile, which Codex by itself then doesn't use either. A conversation that goes on opens in the picked mode's sandbox, since a goal may start a turn before anything else is said, and the person's profile may allow more than the mode: that one turn can read what the profile denies.

If Codex can't open a conversation with the picked profile, it is opened without, in the sandbox for the profile's level. The turn still asks for the profile, and Codex says what is wrong with it. Where nobody picked a mode and the profile it was in is gone from the settings, it goes on in what Codex has by itself, and says so. If Codex can't load the settings at all, or the profile they name isn't there, nothing is opened, as by Codex itself: with a sandbox it would open, and leave open what the profile denies. (A Codex too old to be asked, or profiles without a `default_permissions`, are no reason: the picked mode opens it.) The message fails with its reason, the conversation is kept, and the next message tries again.

An agent that keeps the last mode it was given is put back into its own when the person takes a pick back: ACP agents say at the start of a conversation which one that is (`HarnessSessionState::own_mode`).

Codex also keeps who answers its questions (`approvalsReviewer`), so that goes with every mode: Codex itself in Auto, the person in all others.

Claude Code isn't started with `--allow-dangerously-skip-permissions`. Antigravity isn't started with `--dangerously-skip-permissions` either: Aere passes no extra launch flags and edits no harness settings file, so Antigravity runs in its own live modes. Claude Code takes full access only from its start, so picking that mode starts it again with the same conversation. An agent that leaves full access may have to be started again for it (nobody was asked about the project's files it started with). It gets no message until then (`Thread::starts_again`), and is ended once the turn is over, the commands and subagents that ran in the background by then are done, and it has said in a turn of its own what came of them, for which it has 30 seconds to begin. What it starts meanwhile isn't waited for, nor a job it scheduled or a command it left running for good. A turn of its own takes no message either: what the person writes there waits in line. Stop ends such a turn, or, where none runs, the agent at once. What ended with it, or what it may not have told the end of, the thread says, and so does the next message to the agent (`loft-core/src/thread/starts_again.rs`).

Claude Code names a conversation only when its app asks (`generate_session_title`, what its own apps send). Aere asks once, with the first message.

A model or mode picked before a Codex goal or review goes to Codex first (`thread/settings/update`): those start turns that carry neither. Codex keeps the last mode it was given, so when the person takes a picked one back, Aere asks Codex for its own (`thread/start` with `ephemeral`, a thread nobody uses) and gives it that.

## What Codex's reviewer refuses

In Auto, what Codex wants to do outside its sandbox goes to its own reviewer (`approvalsReviewer: auto_review`). There is no such reviewer without the sandbox: Codex asks only for what the sandbox would stop. What the reviewer refuses (`item/autoApprovalReview/completed`, `denied`) Codex goes on without, a subagent's too. Aere shows it over the message box: "Codex held this back", what it was, the reviewer's reason, and Allow once (`HarnessEvent::HeldBack`, `loft-core/src/thread/held.rs`).

- The card holds no turn. It outlives the turn and a restart. A message the person writes after it came ends it (words that answer a question don't, a file with them does), and so does another agent for the chat. Five at most; the very same step refused again stays one card.
- A yes is what `/approve` in Codex's terminal is: the review goes back to Codex (`thread/approveGuardianDeniedAction`) ahead of a message that says to go on, since the first starts no turn. It goes with that message and no other, is said once, and only in the conversation it is about. While a turn runs the message waits in line, one for all that was allowed meanwhile. Taken out of the line, or with Stop or another agent, the yes is taken back. It travels in that message (`TurnInput::allowed`) and is said only right before Codex gets it, so whatever keeps the message back keeps the yes back too. If that turn fails before Codex has the yes (`HarnessEvent::ToldAllowed` says when), or Aere ends before the yes was given to Codex, the card is back or the message waits in line with its yes. If Aere ends just after, the yes may be lost: it is never given twice. A chat that is archived takes it back. Going on by itself after a usage limit is no message of the person's: the cards stay.
- To Codex a yes is a note in the conversation, no lock: its reviewer looks at the step when it is tried again, and knows of the yes. The note names the command, the address or the permissions, but of a change only the files and of a tool only its name. The card says so there.
- A no is only kept: Codex already goes on without.
- What can't be shown whole (a change or a tool's input nobody saw, a change cut because it is long, more than 6,000 characters: `MAX_HELD_CHARS`, all of which the card shows) is said in the chat, and can't be allowed there.

Tried with Codex 0.180.0.

## OpenCode's helpers

OpenCode (2.6.7 and later) runs its subagents in the background, each in a session of its own, and says what they do in the conversation that began them, marked with `_meta["opencode/child-session"]`. Aere shows that under the call that began the helper (`crates/loft-harness-acp/src/translate/helpers.rs`); of one whose call isn't known only the steps, not its words.

- Aere tells OpenCode, and no other agent, that it takes `opencode/child-session-updates` (in `initialize`, `clientCapabilities._meta`). It is the only way to hear when a helper ends, and what it does once the main answer is over. Without it, all that is marked stops with the answer.
- It says nothing of a helper from before it was last started, also when that gets more to do. Such a step isn't waited for.
- What a helper asks for stays on the card when the main answer ends, and the thread goes on waiting for the person. A card goes when its helper ends, or with a Stop. A message that is stopped before the agent got it takes none along. The same goes for Claude Code's subagents, and for the card in a project's coordinator's chat.
- When a helper ends, OpenCode wakes the agent, which writes once more with no prompt open and no word of when it is done. Aere makes a turn of that, over once the agent has been quiet: 5 seconds after its words, 60 after a step or a thought (`translate/by_itself.rs`). From the helper's end to the agent's first words nothing is said, so the helper is waited for until then, 60 seconds at most: a project's coordinator hears once that the thread is done.
- Stop ends the helpers too, also when nothing but them is at work, and one alone can be stopped at its step. `session/cancel` doesn't reach a helper, `session/close` with its id does. But whoever waited for a helper is woken when it ends, so those that others work for come after them and the agent itself last: with `session/cancel` while it answers, else with `session/close` and `session/resume`.
- `Request::Interrupt` stops an answer only, so that one which comes too late ends nothing else. `Request::StopWork` also stops what works on without one: the Stop button sends it then, but not in the first second after an answer ended. In a project the coordinator still hears that the thread's answer ended, if it hadn't, and that the person stopped the rest.
- A helper has 3 seconds to end, all of them together 12. One that hasn't is said to work on, never to have stopped. If no answer runs, or the conversation doesn't open again, OpenCode's process is ended instead, and the next message begins another one with the same conversation. So it goes at once with an agent that can't stop its background work itself (`Capabilities::stops_background`).
- While something is being stopped, what it still asks is answered with "cancelled" without the person, and a helper that begins is stopped as well.
- An earlier chat that is opened again comes without its helpers' words: `session/load` leaves them out.
- The name of a helper is what a model called it, and is never shown as what the helper asks to do.

Recorded with 2.6.7 and 2.7.0 (npm `@opencode/cli-*`) and a stand-in model: `fixtures/opencode-2.*-helper*.jsonl`, `opencode-2.7.0-goes-on-by-itself.jsonl`.

## When an agent is ended

An agent with nothing to do is ended after `[harness.*] idle_timeout_minutes` (10; 0 is never) and comes back with the next message, in the same conversation. When `idle_timeout_minutes` is left at its default (not explicitly configured), project threads that have received an accepted completion report (`report(done: true)`) rest after 45 seconds so finished threads free memory promptly; unfinished threads, explicit per-harness settings, coordinators, and standalone chats keep the configured timeout. It has something to do while

- a turn runs, or a question waits for the person;
- something runs in the background: commands, subagents;
- it holds something that would end with it: a job it scheduled, a goal it works toward, a command it left running (`HarnessEvent::Holds`).

Changing the agent, or a setting it takes only from its start, ends it at once all the same; the thread then says what was lost. An ended agent has forgotten what was allowed "for this session" and asks again. Only what was allowed for its browser (a site) and for a phone or simulator stays allowed: that is kept with the thread, until the engine stops (ADR-0017 §11, ADR-0020) or another agent takes the thread over.

One that can't open a conversation again in a new process isn't ended (`HarnessEvent::CannotResume`).

## A chat its agent has lost

An agent may not have its own copy of a chat any more: Claude Code cleans them up after a month, and one can be deleted in a terminal. The harness then says `HarnessEvent::LostChat` instead of failing the turn, and the engine starts a new session with what was said, as for another agent that takes over (`loft-core/src/thread/lost_chat.rs`). One line in the chat says so. Nobody is asked, and the message that found it out goes along. `a_chat_its_agent_has_lost_goes_on` in `crates/loftd/tests/real_agents.rs` does it with the real programs.

## Another agent while one works

A pick stops the turn, keeps its last words and hands the chat over (`loft-core/src/thread/takes_over.rs`). An agent that hasn't stopped after 3 seconds is ended, and with it what it left running in the background. The latest pick counts: the agent that works, picked again, keeps the chat.

## An agent's earlier chats

The clock over a chat lists what the agent itself keeps, also from its terminal, and `/resume` opens the same list. Aere reads it when the person opens the list. The agent's files are never changed, and a new name is Aere's own (`<home>/private/earlier-chats.json`).

Delete deletes, as in today's app: straight from this list and for a chat that was opened from it, also when it began in a terminal. Once Undo is over, the agent itself is asked to delete its own copy (`Harness::delete_chats`: Codex `thread/delete`, ACP `session/delete`); one that can't keeps it. The line with Undo says which of the two it is, if that is known (`Deletion::deleters`, `keepers`). Until then nothing was asked of it, and an engine that is killed has deleted nothing. A session that another thread still has isn't deleted.

| | Lists and reads by | Goes on in another folder if its own is gone |
| --- | --- | --- |
| Claude Code | Its files in `~/.claude/projects`: it has no command for that | Yes |
| Codex | `thread/list`, `thread/turns/list` (before that existed `thread/read`). What `codex exec` made isn't in it | Yes, `thread/resume` takes the `cwd` |
| OpenCode | `session/list`, `session/load`, started in a folder of ours | No: it stays in the old one, whatever `cwd` it is given |
| Other ACP agents | The same, started in the chat's own folder. One without `session/list` has no clock | Not known, so no |

`each_tells_its_earlier_chats` in `crates/loftd/tests/real_agents.rs` asks the real programs. A chat that is opened gets a thread in the folder it ran in, and the agent's own session. So what that folder's files start is asked about as in a new project, and an agent that would run there just to read the chat isn't started before that (`Harness::reads_earlier_chats_in_their_folder`): the chat then says that what was said before isn't shown. Which mode it ran in before is nobody's pick here, so it doesn't go on in it (`HarnessSessionState::left_mode`). Only the newest 2000 messages and steps, and 48 MB, are read.

## When an agent has a new version

A chat whose agent has had nothing to do (the list above) for 8 seconds (30 after work in the background) moves to the version that is installed, if that is another one and was seen to start (`Harness::starts`): its agent is ended, and the next message starts the new one. How a new one is noticed is in `loft-core/src/agent_versions.rs`. While the new one doesn't start, or nobody knows yet, an agent with nothing to do isn't ended after `idle_timeout_minutes` either: the chat would come back on one that is broken. `starts` must also say yes when nobody is signed in; `each_starts_with_nobody_signed_in` in `crates/loftd/tests/real_agents.rs` asks the real programs.

## What pays for a chat

A small tag on the model says it: a plan, an API key, a balance, or nothing. It is only what the agent itself says, or what decides it for sure; else there is no tag. No part of a key is read: only which kind of account there is, and the name of a variable.

| Agent | Asked | What decides |
|---|---|---|
| Claude Code | `initialize` answers with `account` | `apiKeySource` first, then the plan. A variable is only named if it came from the person's shell |
| Codex | `account/read`, and a session's `modelProvider` | Its own sign-in, which is an account or a key: it leaves keys in the environment alone. With another provider's models, nothing is said |
| OpenCode | 1.x: `opencode providers list`, `opencode models --verbose`. 2.x: `opencode serve --stdio` for a second or two, on this computer only and with a password of its own, without the settings of a project, asked with `opencode auth list` and `GET /api/model` | The company in the model's name, and the first of its connections. A model whose price is 0 is free, where the company doesn't say 0 for what a plan covers |
| Antigravity | The tier its session says | Its key from Settings, when it was started with one |
| Copilot, Kiro | – | They don't say |

It stands on each model (`ModelInfo::pay`). A chat's own session may say something else, as its project's settings can bring a key: that counts for this chat alone (`who_pays.rs`), and the agent is asked again, as somebody may have signed in to another account in a terminal. A project's own key counts between the chat's sessions too; what a session only still had from an account before ends with it. After a sign-in here, or another key or program in Settings or the shell, the agent is asked anew. OpenCode is asked beside its list of models, which doesn't wait for it: after a sign-in here, when it lists a company it didn't have before, and with Refresh. If it doesn't answer within 20 seconds there is no tag, rather than the one of last time.

**Not seen:** a key in OpenCode's own `opencode.json` (no tag); OpenCode's Go plan going over to the balance once it is used up (it stays "Go plan"); another account signed in to in a terminal, until that agent's next session or Refresh; a project's own key, before the chat's first session, and after the engine started again until its next one (it shows the account).

## Signing in again from the iPhone

When an agent's sign-in here ended, the iPhone says so and can sign it in again. The agent does that by itself, as in Settings ▸ Agents, in the way that ends on another device (`Way::of(agent, true)`):

| Agent | How one is known to be out | On the phone | Whose account it is then |
|---|---|---|---|
| Claude Code | `claude auth status`, or a message refused with `authentication_failed`; offered three days before `loginExpiresAt` | Its page gives a code | Compared: `email` |
| Codex | `account/read`, or a message refused with `unauthorized` | Its page takes a code | Compared: `account/read` |
| Antigravity | `agy login --status`, or ACP's `-32000` at a chat's start | Its page gives a code | It doesn't say |
| OpenCode | ACP's `-32000` at a chat's start, after it answered in another | An account it had, where one of the ways ends on another device | It doesn't say |

- A refused message counts for more than what the agent says of itself: a token that its service took back still looks like a sign-in.
- The harness sends `HarnessEvent::SignedOut` before the turn's end, and the chat says "Claude Code isn't signed in. Sign in from Settings ▸ AI Agents, then go on here." The iPhone app knows that line by its words and keeps the message for afterwards: change both or neither. A chat that is paid by a key keeps the agent's own words, and so does Claude Code with a token in its environment: signing in wouldn't change them.
- While a phone has it, Settings here shows the agent as being signed in, without its page. Signing in here takes it over.

What a phone may in this: [who-may.md](who-may.md#from-the-persons-other-machines). **Not tried:** a real account of any of them.

## An API key in the place of an account

Claude Code, Codex and Antigravity can be signed in with a key of the person's (Settings ▸ Agents, the first start, or the iPhone): one for each agent on this computer. OpenCode has one for each service, beside these. Nothing is written into an agent's settings, and no key is ever an argument. Tried with the real programs and made-up keys.

| Agent | Gets it | Keeps it | The account it had |
|---|---|---|---|
| Claude Code | In `ANTHROPIC_API_KEY`, which it takes before its own sign-in | Aere, in `<home>/private/keys.json` | Stays, and pays again once the key is gone |
| Codex | On its standard input: `account/login/start` of `codex app-server`, with `apiKey` | Codex, where it keeps its sign-in | Is signed out: it has one or the other |
| Antigravity | On its standard input, right after `initialize`: `authenticate` with `gemini-api-key` and `_meta.apiKey`. It counts while that program runs | Aere, as Claude Code's | Stays |

- None of them looks whether a key works when it gets it. So the service is asked first; if it can't be reached, the person may keep the key all the same.
- A key or token in the person's shell, or in the agent's settings here, wins over Claude Code's.
- `GEMINI_API_KEY` alone does nothing in Antigravity: it also wants a word in its settings. If its program takes no key, a chat with one says so and doesn't start, rather than being paid by the account.
- Signing in with the account here takes the key away: the person said who is to pay.
- What is left of a plan, and which models and commands there are, is asked with the key too: the plan of an account that waits is nobody's business then.
- A chat at work ends its turn as it began. The next message starts its agent with the new key.

Where a service of the person's own answers for Codex (`model_provider`), Codex keeps a key and never uses it: it is given none there. One from before is still found and removed.

Work that goes on in the background while the key changes stays on the old account. What it says of its plan, and a limit that stops it, doesn't count for the new one (`PlanUse::is_on_former`).

The code: `loft-core/src/keys/own.rs`, `loft-harness-acp/src/own_key.rs`, `take_key` in `loft-harness-codex`. **Not tried:** a real key, and what Antigravity's own sign-in does after a chat with one. Copilot and Kiro have no such way here.

## OpenCode's Go plan

How much of it is used isn't in ACP. OpenCode's own service says it (2.x): `GET /api/experimental/usage/limits`, once `opencode auth list` has answered, which is when it has settled whose account it is. `data.go` has `rolling` (5 hours), `weekly` and `monthly`, each with `percent`, `limited` and `resetsAt`. Without `go` there is no such plan; `data: null` means nobody is signed in to an OpenCode account (a key alone doesn't do: the app says to sign in); an answer without `data` means its website is out of reach. Tried with 2.5.1, 2.6.7 and 2.7.0, a made-up account and a stand-in for the website. The two older ones also say "out of reach" for a sign-in that has ended. No saved key is read, and of the answer only the numbers are kept (`aere-limits/src/opencode.rs`).

It costs a start of its program, a second or so. So one look counts for all chats, for 3 minutes, a failed one for 1 minute, and:

- where a chat on the plan begins, the service that is started for what pays is asked this too, not a second one;
- else it is started when somebody opens the usage card of a chat on the plan or Settings ▸ Usage, when a reply on the plan has ended, for an iPhone that is connected, or when another agent runs low and this one would go on with a model of the plan; each only if the last answer is too old;
- after a reply on the plan that failed it is asked afresh, and a sign-in or sign-out here forgets it.

While it doesn't answer, what it said before is shown for an hour, without a limit that began anew since.

Only a chat whose model is `opencode-go/…` shows it, and only for that it counts as near a limit. What OpenCode says a chat costs is each token at the model's list price, on the plan too: there it is "at API rates", not "spent". It is one sum for the chat, so after a move to a model that is paid per use it stays "at API rates".

## Codex's commands

Codex can say late, or never, that a command has ended ([openai/codex#64531](https://github.com/openai/codex/issues/64531); seen on a Mac when the command leaves something running that holds its output). So an end counts also after its turn, and in a later one. While a command stands open that Codex has gone on from, Codex is asked what still runs (`thread/backgroundTerminals/list`, after 5 seconds, then less and less often), and a command that is missing twice in a row has ended. While the person is asked about one, it isn't looked for: it hasn't run (its `processId` is null). What still runs after the turn is asked for once in 10 minutes, or an agent whose command ended unsaid would never rest.

A command comes wrapped in the login shell, in quotes of several kinds (`/bin/zsh -lc "rg -n 'a |b' docs"`). It is taken out with `shlex`, and only when wrapping it again gives the same line; else the line is shown as it came. A step is called by Codex's short form (`commandActions`) and has the whole command in it; a question shows the whole command.

Its links have the address in angle brackets, so that it can have spaces: `[name](</my site/index.html>)`. A link or picture that is still arriving isn't shown until it is whole (`items::arrived`).

## Codex's permissions, decisions and speed tiers

- `item/permissions/requestApproval` opens a real permission card showing sanitized `fileSystem`/`network` grant lines (with Unicode bidi, zero-width/BOM, line/paragraph separators on single-line fields, and control characters stripped via `loft_protocol::command_text::clean_display`); invalid/empty profiles decline immediately (`{"permissions": {}, "scope": "turn"}`), and oversized profiles are decline-only with `grant_lines` capped and `input` omitted.
- `availableDecisions` is bounded (`MAX_APPROVAL_DECISIONS = 16` non-reject choices, always preserving `decline` and `cancel`), fails closed (decline-only) if a non-empty list has all entries filtered out, never sends an unvalidated `proposedExecpolicyAmendment`, discloses permanent rules in `detail["always"]`/`detail["covers"]` (dropping `AllowSession` if multiple distinct permanent allow amendments exist), skips amendments over 90 chars or with control/bidi chars, skips `applyNetworkPolicyAmendment` with `action: "deny"` until a distinct permanent-deny decision exists, and strips `acceptForSession`/amendments on `kind == "humanCommand"`.
- Live `serviceTiers` ("Speed") and `defaultServiceTier` from `model/list` are parsed into `ModelInfo` with translator sticky-tier reset state (live UI/RPC speed-tier selection is deferred to a follow-up).
- ACP `current_mode_update` updates both legacy modes and `configOptions` mode entries (accepting `currentModeId` or `modeId`), validates the new choice against the offered values, and ignores updates while a mode switch is in flight.
- Recorded real-CLI fixtures for Codex `item/permissions/requestApproval` / `applyNetworkPolicyAmendment` / `humanCommand` / `serviceTiers` and Antigravity's MCP tool envelope `tool_kind`/`title` are still pending; current coverage uses stand-in unit tests.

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

If an ACP agent refuses the model that was picked, or has none such, the chat goes back to the one the agent is on, and that is what it says and asks for from then on (`HarnessEvent::StaysOnModel`). A session that merely starts without listing the picked model leaves the pick alone: another start may have it. So does a thread that follows its project's model: it asks for that again when it starts.

Copilot was tried only up to its sign-in (1.0.129), without an account. Everything after that is tested with a stand-in.

The Mac app's `AgentAdapterCopies` has no counterpart here: it looks after copies of the connector Claude Code needs there, and this engine runs `claude` itself.
