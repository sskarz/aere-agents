---
name: aere-ssh-to-other-machines
description: The person has other computers, and commands in this chat run on this one only. For a request that names another one ("on the Mac mini", "on my MacBook Air") or means one. From a chat in Aere Agents, `aere-ssh <name> "command"` runs a command on it.
---

# The person's other machines

This chat's commands run on one computer. What they say of its system, or a file they write, says and changes nothing on the others.

- `aere-ssh mac-mini "npm test"` runs a command there, as the person. Names are in small letters with dashes: "Mac mini" is `mac-mini`. A name it doesn't know, `aere-ssh list`, is answered with those it knows.
- `scp -S aere-ssh` and `rsync -e aere-ssh` work too.
- It reaches Aere through a socket on this computer. A command sandbox keeps it from that, so it works only outside of one, from the first call on. In Codex that takes `sandbox_permissions` set to `require_escalated` and a `justification`.
- Aere asks the person once in each chat. The command waits for their answer, for 90 seconds; a later answer comes as a message.
