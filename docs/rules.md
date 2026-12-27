# How a change gets in

These hold for every change, written by a person or an agent.

## The change

1. Stay in your piece's folders. Need something from another piece? A small pull request there first.
2. `cargo fmt --all --check` and the clippy runs and tests in `.github/workflows` pass on Linux, Mac and Windows.
3. A test for every rule. Agents are always stand-ins in tests, never a real account.
4. No token, key, email or private address in a log, a test, a recorded line or a commit.
5. Text from agents, files, the network and other machines is untrusted: a limit on every length and count, every path checked, nothing run from it.
6. Stay light: no polling, no thread per chat, nothing runs while nothing happens.
7. `unsafe` only with a comment that says why it is sound. A crate of ours that needs it has `#![deny(clippy::undocumented_unsafe_blocks)]`.
8. A new dependency needs a reason in the pull request, a licence `deny.toml` allows, and no known holes.
9. Code taken from another project keeps its notice, and `THIRD_PARTY_NOTICES.md` names it with the commit it came from.

## The reviews

By someone (or an agent) who didn't write the change and gets the code, not the writer's opinion of it. What they find is fixed or answered before the merge.

- **Every change:** the code itself. Is it right, and is it as small as it can be?
- **Every major change** also gets two more, each on its own:
  - **Security.** What can a bad agent, page, file, device or other program on the machine do with this?
  - **Tests.** Would each one fail if the code were wrong? Could one fail when the code is right?

A change is major when it adds a crate or a dependency, opens a socket or a file someone else can write, starts a program, handles keys or permissions, changes what is said between the parts, or changes more than about 300 lines.

## Tests that never flake

- Wait for the thing itself, never for a length of time. A time limit is only there to end a hung test.
- A test that starts a script it wrote writes it with `loft_config::write_program`.
- No fixed port, no fixed path in a shared folder, no order between tests, no network.
- Time, ids and chance are handed in, so a test can set them.
- GitHub runs the tests of our own crates (`aere-*`) 25 times over on each of the three systems, and once more on one thread and in a release build. One failure in 25 is a failure.
- Each copy of the repo has its own `target` folder. Two copies that share one run each other's tests.
- A flaky test is a bug in the test or in the code. Find which and fix it. Never skip it, never try again until it passes.

## The code we build on

agentloft's crates keep their names and their Apache-2.0 licence, so its fixes can be merged: `git fetch https://github.com/agentloft/agentloft main && git merge FETCH_HEAD`, read like any other change first. Change them in place where that is the smallest change, and put what is new into a crate of our own (`aere-*`).

The first change to a file of agentloft's puts `Changed for Aere Agents.` in a comment on its first line (its licence asks for that).

A merge from agentloft takes nothing under `.github/`, and `release.yml` stays deleted: theirs publishes.

A crate of ours writes `license = "GPL-3.0-only"`, `version = "0.0.0"` and our `repository` itself; what the workspace gives is agentloft's. `check.yml` looks at the licence.
