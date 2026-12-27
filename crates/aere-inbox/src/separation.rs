//! Where a thread works.

/// How far a thread is kept from the others, the least first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Separation {
    /// Right in the project's folder, with whoever else works there.
    Folder,
    /// In a copy of its own.
    OwnCopy,
}

/// Who asks for a thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartedBy {
    Person,
    /// Any agent. A plan of the coordinator's too, when the person only pressed Start: they didn't choose the place.
    Agent,
}

/// Where a new thread works in a folder whose own setting is `project`. An agent may ask for more separation, never for less: a
/// project whose threads each work in their own copy isn't overruled by its coordinator. The person can.
pub fn separation(project: Separation, asked: Option<Separation>, by: StartedBy) -> Separation {
    let asked = asked.unwrap_or(project);
    match by {
        StartedBy::Person => asked,
        StartedBy::Agent => asked.max(project),
    }
}
