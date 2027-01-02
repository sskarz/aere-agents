//! Where the person's iPhone and their other machines come in. They speak the language of today's iPhone app (`aere-wire`), over a line of
//! their own (`aere-secure`) or over SSH, and what they ask becomes the engine's own requests.
//!
//! | | |
//! |---|---|
//! | [`Door`] | The port, the lines, the clock and the file with the devices. Does what the host says |
//! | `host` | What a device that came in sees and does. No socket, no clock: a test takes every step |
//! | `host::grants` | What each device may besides opening projects, and the question when one asks for it |
//! | `host::shells` | This machine's terminals, for the devices that may |
//! | `host::works`, `pipe` | Agents of the person's other machines work on this one with `ssh`: whether they may, and the bytes of it |
//! | `jobs` | What takes a moment: a message, a new chat, a folder |
//! | `notes`, `artifacts`, `kept` | What agents remember and what they made: only for a phone, and only while one looks |
//! | `settings`, `setup`, `plugins` | How agents work here, how a project is set up and what each agent has for all chats: only for a phone, and only while one looks |
//! | `work`, `chat`, `steps`, `asks`, `agents` | The engine's projects, chats, steps, questions and agents, as a phone shows them |
//! | `files`, `folders` | What a phone sends, and where a project may be |
//! | `ssh` | A machine that is opened by the address that the person uses for SSH |
//! | `nearby`, `notices`, `tailscale` | Where this machine is, how devices find it, and which of them are the person's own |
//! | `reach`, `finder`, `seen` | The other way: the machines that this one opens, and how they are found and connected |
//! | `reach::works` | The other end of that `ssh`, where the agent is |
//! | `reach::said`, `mirror`, `pages` | What they say, made harmless, as this machine's app hears it, and what the person does there |
//!
//! # Who gets what
//!
//! - One that nobody allowed gets the greeting, and nothing of what is here. The person sees six digits on both sides and says yes on
//!   this machine. `aere-secure` decides about that, and counts the tries.
//! - Before each thing that a device asks for it is looked at whether it is still allowed.
//! - A phone may do less than another machine: allow a step once, never for good; add only the folders it is offered; make none.
//! - No device gets a terminal by being connected: that is off until the person turns it on for that device, at this machine. It is looked at
//!   again before each thing a device says about one.
//! - Agents of another machine may work here unless the person says never, which counts at the very next thing one says. Those of a phone
//!   never. Which chats may is asked where the agent is.
//! - Whatever is asked, the engine behind [`Engine`] refuses what is no device's business.
//!
//! # When it does nothing
//!
//! It listens only while the page for it is open, or once a device was allowed that comes without SSH. It follows the engine only while a
//! device is here, and ten minutes longer. It keeps lines to other machines only while somebody looks at them ([`Door::watch`]). Otherwise
//! it waits. Only while it listens, it looks once a minute whether this machine is on
//! another network.

mod agents;
mod artifacts;
mod asks;
pub mod awake;
mod chat;
mod door;
mod engine;
mod files;
mod finder;
mod folders;
mod host;
mod host_screen;
mod jobs;
mod kept;
mod nearby;
mod net;
mod notes;
mod notices;
mod pipe;
mod plugins;
mod reach;
mod seen;
mod settings;
mod setup;
mod ssh;
mod steps;
mod tailscale;
mod text;
mod work;

#[cfg(test)]
mod tests;

pub use door::{
    CardResult, ChatThere, Door, Looking, Machines, PORTS, Seat, Settings, TerminalThere, Unsaved,
};
pub use engine::{
    Beginning, Change, Engine, GuestBrowser, GuestChat, Made, MadeThing, MadeVersion, NewChat,
    NewKey, NewProject, NewShell, NotKept, Read, Screen, ScreenCapture, ScreenShareInfo,
    ServedFile, ServedPart, Shell, ShellChange, Shells, Usual, UsualChange,
};
pub use host::Machine;
pub use host_screen::HostScreen;
pub use nearby::is_this_machine;
pub use pipe::Line;
pub use reach::{Came, Told, WorkThere};
pub use ssh::Ssh;
pub use tailscale::FindProgram;
