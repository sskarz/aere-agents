//! Artifacts: a finished thing an agent made for the person to look at and keep, a page, a document, a diagram or a picture. A copy that
//! Aere keeps, apart from any repository, with a new version for every change.
//!
//! What agents make is untrusted. This crate
//!
//! - reads what an agent hands over, its text or a file or folder of its own ([`Reach`]), within [`limits`];
//! - keeps the versions and the person's comments on them ([`Artifacts`]), each version whole or not at all;
//! - writes the HTML for documents, diagrams and pictures ([`view_html`]);
//! - says what each request of a page gets ([`Artifacts::answer`]), so that a page reaches no network but a few libraries, no disk and no
//!   other artifact.
//!
//! It has no window, no socket and no clock: the time (milliseconds since 1970) and new ids are handed in. Every call that reads or writes
//! blocks until it is done, and a version can be 25 MB: call from a thread that may wait.
//!
//! # What the host has to do
//!
//! - One [`Artifacts`] at a time per store: opening it settles what the last run left.
//! - Hand in [`Reach::roots`] as the person chose them, never as an agent names them, and make each [`Folder`] once, then.
//! - Give a page nothing but [`Artifacts::answer`], for every request of every frame, and run [`guard_script`] before any script of any frame.
//!   The headers alone don't cover all that a page can start: WebRTC, WebTransport, connecting or looking up a name ahead of time. Those
//!   have to be off in the browser itself.
//! - Intercept a page's service workers' requests like its own, or have the browser pass them by (`Network.setBypassServiceWorker`): the policy
//!   allows none, and one that got in would answer the page's next load without any policy.
//! - In Chrome, also give the view's browser context a proxy that leads nowhere, for every address but [`LIBRARIES`] (this computer's own too:
//!   `<-loopback>`). Speculation rules load pages past both the policy and the host's interception, and only that stops them.
//! - Let a view load only [`Shown::address`] ([`Shown::may_go_to`]; answer any other with 204, so that the page stays), give it storage that is thrown away, and refuse new windows, downloads,
//!   the camera, the microphone and the place. A link opens elsewhere, after the person has seen its address ([`opens_outside`]).
//! - Titles, summaries, notes and file names are the agents' words. They are one line of what shows, no more: still show them as data.

mod artifacts;
mod comments;
mod design;
mod diagnostics;
mod doc;
mod edit;
mod export;
mod hands;
mod kit;
mod markdown;
mod part;
mod payload;
mod problem;
mod range;
mod reach;
mod render;
mod serve;
mod slides_file;
mod spec;
mod store;
mod svg;
mod video;
mod words;

pub mod limits;

pub use artifacts::{
    Artifact, Change, Drafted, Drew, Look, Maker, Place, ReadText, ResolvedComments, Saved,
    Version, is_full, matches, title_line,
};
pub use comments::{Anchor, Comment, CommentState, Update, clean_body, message, message_header};
pub use design::{
    DESIGN_FILE, Design, Dial, DialKind, Drawn, Frame, FrameOverlap, Line, Note, SLIDE,
    broken_link_targets, is_page, loose_ends,
};
pub use diagnostics::{Diagnostics, Overlap, widths};
pub use edit::{Edit, apply};
pub use export::{
    Format, copy_title, file_name, folder_name, formats, write_files, write_folder, zipped,
};
pub use kit::notebook_css;
pub use part::{Part, Place as OnDesign, answer_in, design_message, for_canvas};
pub use payload::{Kind, Payload, is_safe_name};
pub use problem::Problem;
pub use range::ServedPart;
pub use reach::{Folder, Reach};
pub use render::{doc_html, doc_state, text_of, view_html};
pub use serve::{
    Answer, CANVAS_FILE, CANVAS_STYLE_FILE, EYES_TELL, EYES_WORLD, KIT_FILE, LIBRARIES,
    MERMAID_FILE, Origin, Response, SCRIPT_FILE, Served, Shown, VIEW_FILE, eyes_script,
    from_canvas, guard_script, opens_outside, webkit_rules,
};
pub use slides_file::{SLIDE_WORDS, Slide, Words, power_point};
pub use spec::{Coverage, CoverageItem, KindSpec, ProjectSpec, SpecKind, SpecMode};
pub use store::Artifacts;
