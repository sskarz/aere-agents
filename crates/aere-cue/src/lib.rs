//! Cue, the index card with eyes from the Aere Agents icon: how he moves ([`Play`]), what he does in a chat ([`Perch`]) and on the sidebar's
//! button ([`Peek`]), and his picture
//! ([`draw`]). Sanskar picked how he lives in Aere from a playable mockup ("Playful"); the Mac browser and the iPhone app have the same.
//!
//! No window code: whoever shows him passes on the time, where he stands, the pointer and what the agent does. He is drawn as one small picture
//! and not as paths, which cost GPUI two more pictures as large as the window. Standing still he is drawn once.

mod body;
mod fleck;
mod onboarding;
mod peek;
mod perch;
mod picture;
mod play;

pub use body::{Eyes, Face, HEIGHT, Mark, Point, WIDTH, at};
pub use onboarding::{
    CueReaction, FolderHistoryEntry, FolderOption, FolderPick, OnboardingStep,
    insert_chosen_folder, leaf_name, merge_recent_folders, onboarding_news, quiet_onboarding_news,
    selected_folder_path,
};
pub use peek::{Agents, Peek};
pub use perch::{Doing, Ended, Job, News, Perch, Seen};
pub use picture::{Inks, Picture, draw, draw_peek};
pub use play::{Act, Play, Seat, State, Touch};
