//! A call read into a typed value. What an agent sends is untrusted, and most of what is wrong with it is a slip, so
//! each refusal says what to do instead. Nothing is guessed: a field of the wrong kind is refused, not skipped.

use std::fmt;

use serde_json::{Map, Value};

use crate::answer::{artifacts, memory as notes, threads};
use crate::text::{Words, closed_up, fits, hidden, shown, single_line};
use crate::tool::Name;
use crate::{Agent, ArtifactKind, Refusal, Role, Seat, limits};

/// A thread of the project: "t2".
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ThreadId(pub u32);

impl fmt::Display for ThreadId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "t{}", self.0)
    }
}

/// Where to answer a thread of another project, or a chat outside projects, that wrote: "chat-1a2b3c4d". It works only in the
/// chat that got its message.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ChatAddress(pub u32);

impl fmt::Display for ChatAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "chat-{:08x}", self.0)
    }
}

impl ChatAddress {
    fn named(text: &str) -> Option<Self> {
        let (start, digits) = text.split_at_checked(5)?;
        let is_one = start.eq_ignore_ascii_case("chat-")
            && digits.len() == 8
            && digits.bytes().all(|one| one.is_ascii_hexdigit());
        let digits = is_one.then(|| u32::from_str_radix(digits, 16).ok());
        digits.flatten().map(Self)
    }
}

/// An artifact of the project, or of a chat outside projects: "a4".
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ArtifactId(pub u32);

impl fmt::Display for ArtifactId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "a{}", self.0)
    }
}

/// What an agent asked for, within every limit that can be told from the call alone. Texts are trimmed and not empty, and
/// those that a person or another agent sees hide nothing ([`crate::hides_text`]).
#[derive(Clone, Eq, PartialEq)]
pub enum Call {
    ListThreads {
        /// Include live models and efforts for installed agents.
        models: bool,
    },
    ReadThread {
        thread: ThreadId,
        last: usize,
    },
    StartThread(Start),
    MessageThread {
        to: To,
        /// Empty only with `forward`: then it is the coordinator's note.
        text: String,
        /// The person's latest message goes there as theirs.
        forward: bool,
    },
    ReadReports {
        last: usize,
    },
    ProposeThreads(Vec<Planned>),
    ResolveThread {
        thread: ThreadId,
        /// The agent says that the person wants a thread at work stopped. Only the engine knows whether they can have.
        stop: bool,
    },
    ReopenThread(ThreadId),
    AskCoordinator {
        question: String,
    },
    Report {
        text: String,
        done: bool,
        /// It can't go on without help. Then it isn't done, whatever it says.
        stuck: bool,
    },
    /// None: what the project has, and what can be asked for.
    ProjectSetup(Option<Setup>),
    AskPerson(PersonQuestion),
    Memory(Command),
    CreateArtifact {
        title: String,
        kind: ArtifactKind,
        summary: String,
        content: Option<Content>,
        open: bool,
        based_on: Option<BasedOn>,
        skip_spec_reason: Option<String>,
    },
    /// At least one of `content`, `title`, `summary` or `resolve_comments` is there.
    UpdateArtifact {
        artifact: ArtifactId,
        note: String,
        content: Option<Content>,
        /// A design's page that `content` is for.
        file: Option<String>,
        title: Option<String>,
        summary: Option<String>,
        resolve_comments: ResolveComments,
        skip_spec_reason: Option<String>,
    },
    EditArtifact {
        artifact: ArtifactId,
        note: String,
        /// None: the main one.
        file: Option<String>,
        edits: Vec<Edit>,
        resolve_comments: ResolveComments,
        skip_spec_reason: Option<String>,
    },
    ListArtifacts {
        last: usize,
        /// "coordinator" or a thread's id, in lower case.
        made_by: Option<String>,
        words: Words,
    },
    ReadArtifact {
        artifact: ArtifactId,
        file: Option<String>,
        /// None: the latest.
        version: Option<usize>,
        /// 0-based character offset into the file.
        offset: Option<usize>,
        /// At most this many characters.
        limit: Option<usize>,
        /// As it looks, with what is wrong on it.
        picture: bool,
    },
    NotifyPerson {
        message: String,
        title: Option<String>,
    },
    EarlierChat {
        words: Words,
        before: Option<usize>,
        /// Show this one whole; the rest doesn't count then.
        message: Option<usize>,
    },
}

/// Only which tool: the words are the person's and the agents', and a log is no place for them.
impl fmt::Debug for Call {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name().as_str())
    }
}

impl Call {
    pub fn name(&self) -> Name {
        match self {
            Self::ListThreads { .. } => Name::ListThreads,
            Self::ReadThread { .. } => Name::ReadThread,
            Self::StartThread(_) => Name::StartThread,
            Self::MessageThread { .. } => Name::MessageThread,
            Self::ReadReports { .. } => Name::ReadReports,
            Self::ProposeThreads(_) => Name::ProposeThreads,
            Self::ResolveThread { .. } | Self::ReopenThread(_) => Name::ResolveThread,
            Self::AskCoordinator { .. } => Name::AskCoordinator,
            Self::Report { .. } => Name::Report,
            Self::ProjectSetup(_) => Name::ProjectSetup,
            Self::AskPerson(_) => Name::AskPerson,
            Self::Memory(_) => Name::Memory,
            Self::CreateArtifact { .. } => Name::CreateArtifact,
            Self::UpdateArtifact { .. } => Name::UpdateArtifact,
            Self::EditArtifact { .. } => Name::EditArtifact,
            Self::ListArtifacts { .. } => Name::ListArtifacts,
            Self::ReadArtifact { .. } => Name::ReadArtifact,
            Self::EarlierChat { .. } => Name::EarlierChat,
            Self::NotifyPerson { .. } => Name::NotifyPerson,
        }
    }
}

#[derive(Clone, Eq, PartialEq)]
pub struct Start {
    /// None: the project's own.
    pub agent: Option<Agent>,
    /// Live model id, validated by the engine against the live model list.
    pub model: Option<String>,
    /// Live effort id for that model.
    pub effort: Option<String>,
    /// None: named from the task.
    pub title: Option<String>,
    /// Empty when only the person's message is to go there.
    pub task: String,
    pub forward: Forward,
    /// None: as each folder is set.
    pub workplace: Option<Workplace>,
}

/// Whether a new thread gets the person's latest message.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Forward {
    /// It has to: refuse the call when there is none to forward.
    Latest,
    /// When there is one. Without one and without a task, the answer is [`threads::Problem::NeedsTask`].
    IfThereIsOne,
    None,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Workplace {
    OwnCopy,
    ProjectFolder,
}

/// Who gets a message.
#[derive(Clone, Eq, PartialEq)]
pub enum To {
    Thread(ThreadId),
    /// The coordinator of the project with this name. Empty: a chat outside projects named none.
    Project(String),
    /// Whoever wrote from there.
    Chat(ChatAddress),
}

/// A thread of a plan, for the person to start.
#[derive(Clone, Eq, PartialEq)]
pub struct Planned {
    /// None: the project's own.
    pub agent: Option<Agent>,
    pub title: String,
    pub task: String,
}

/// What an agent wants to change about its project. Whether that can be, and whether it is anything new, only the engine knows.
#[derive(Clone, Eq, PartialEq)]
pub enum Setup {
    Tool {
        name: String,
        /// A command or a web address.
        run: String,
        /// The names of its keys, never a value.
        keys: Vec<String>,
    },
    Skill {
        name: String,
        /// When to use it, in one line.
        description: String,
        text: String,
    },
    Instructions {
        /// All they say from then on. Empty: nothing any more.
        text: String,
        models: Models,
    },
    Models(Models),
}

/// As the agent named them, on one line. None: that one stays.
#[derive(Clone, Default, Eq, PartialEq)]
pub struct Models {
    pub coordinator: Option<String>,
    pub threads: Option<String>,
    pub threads_agent: Option<String>,
}

/// A question for the person's card.
#[derive(Clone, Eq, PartialEq)]
pub struct PersonQuestion {
    pub question: String,
    pub header: Option<String>,
    /// None (an open question) or at least two.
    pub options: Vec<String>,
    pub multi_select: bool,
}

/// A command on the memory. The note's own rules (front matter, size, secrets) are for whoever keeps the notes.
#[derive(Clone, Eq, PartialEq)]
pub enum Command {
    /// None: the index and the list of notes.
    View(Option<MemoryFile>),
    Create {
        file: MemoryFile,
        text: String,
    },
    Replace {
        file: MemoryFile,
        old: String,
        new: String,
    },
    Delete(MemoryFile),
}

/// `MEMORY.md` or a note's file name: ASCII letters, digits, `-` and `_`, then `.md`. So it is no path to anywhere else.
#[derive(Clone, Eq, Hash, PartialEq)]
pub struct MemoryFile(String);

impl MemoryFile {
    pub const INDEX: &str = "MEMORY.md";

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_index(&self) -> bool {
        self.0 == Self::INDEX
    }

    pub fn named(name: &str) -> Option<Self> {
        if name.eq_ignore_ascii_case(Self::INDEX) {
            return Some(Self(Self::INDEX.to_owned()));
        }
        let (stem, end) = name.split_at_checked(name.len().checked_sub(3)?)?;
        let is_plain = |one: u8| one.is_ascii_alphanumeric() || one == b'-' || one == b'_';
        let fits = name.len() <= limits::NOTE_NAME
            && end.eq_ignore_ascii_case(".md")
            && stem.starts_with(|first: char| first.is_ascii_alphanumeric())
            && stem.bytes().all(is_plain);
        fits.then(|| Self(name.to_owned()))
    }
}

/// An artifact another one is based on: `a4`, or `a4@v2`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BasedOn {
    pub artifact: ArtifactId,
    pub version: Option<u32>,
}

/// Whether an update or edit asked to resolve comments. Present even for `null`
/// or an empty list: the agent addressed comments explicitly, so Aere does not
/// implicitly resolve others on that save.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum ResolveComments {
    #[default]
    Absent,
    Present {
        numbers: Vec<u32>,
        invalid: usize,
        not_an_array: bool,
    },
}

impl ResolveComments {
    pub fn is_present(&self) -> bool {
        matches!(self, Self::Present { .. })
    }
}

/// What an artifact is made from.
#[derive(Clone, Eq, PartialEq)]
pub enum Content {
    Text(String),
    /// As the agent wrote it: whoever reads the file checks that it is inside the chat's folders.
    Path(String),
}

/// `old` has to be in the text exactly once.
#[derive(Clone, Eq, PartialEq)]
pub struct Edit {
    pub old: String,
    pub new: String,
}

/// Reads a call of `name` with `arguments` from the agent of `seat`.
pub fn read(seat: Seat, name: &str, arguments: Value) -> Result<Call, Refusal> {
    let tool = seat.offered(name)?;
    let mut given = Fields::new(tool.as_str(), arguments)?;
    match tool {
        Name::ListThreads => Ok(Call::ListThreads {
            models: given.flag("models")?,
        }),
        Name::ReadThread => Ok(Call::ReadThread {
            thread: given.thread()?,
            last: given.last(10, limits::READ_ENTRIES)?,
        }),
        Name::StartThread => start(&mut given).map(Call::StartThread),
        Name::MessageThread => message(seat, &mut given),
        Name::ReadReports => Ok(Call::ReadReports {
            last: given.last(10, limits::REPORTS)?,
        }),
        Name::ProposeThreads => plan(&mut given).map(Call::ProposeThreads),
        Name::ResolveThread => resolve(&mut given),
        Name::AskCoordinator => Ok(Call::AskCoordinator {
            question: given.needed_said("question", limits::MESSAGE)?,
        }),
        Name::Report => Ok(Call::Report {
            text: given.needed_said("text", limits::MESSAGE)?,
            done: given.flag("done")?,
            stuck: given.flag("stuck")?,
        }),
        Name::ProjectSetup => setup(&mut given).map(Call::ProjectSetup),
        Name::AskPerson => question(&mut given).map(Call::AskPerson),
        Name::Memory => memory(&mut given).map(Call::Memory),
        Name::CreateArtifact => create(&mut given),
        Name::UpdateArtifact => update(&mut given),
        Name::EditArtifact => edit(&mut given),
        Name::ListArtifacts => Ok(Call::ListArtifacts {
            last: given.last(20, limits::LISTED_ARTIFACTS)?,
            made_by: given
                .line("made_by", limits::ECHO)?
                .map(|by| by.to_lowercase()),
            words: given.words()?,
        }),
        Name::ReadArtifact => Ok(Call::ReadArtifact {
            artifact: given.artifact()?,
            file: given.path("file")?,
            version: given.number("version")?,
            offset: given.number("offset")?,
            limit: given.number("limit")?,
            picture: given.flag("picture")?,
        }),
        Name::NotifyPerson => notify(&mut given),
        Name::EarlierChat => Ok(Call::EarlierChat {
            words: given.words()?,
            before: given.number("before")?,
            message: given.number("message")?,
        }),
    }
}

fn notify(given: &mut Fields) -> Result<Call, Refusal> {
    let raw = match given.take("message") {
        None => return Err(Refusal::new("notify_person needs message.")),
        Some(Value::String(text)) => text,
        Some(_) => return Err(given.is_not("message", "text")),
    };
    let message = crate::text::single_line(&raw, limits::NOTIFY_MESSAGE);
    if message.is_empty() {
        return Err(Refusal::new("notify_person needs a non-empty message."));
    }
    let title = match given.take("title") {
        None => None,
        Some(Value::String(text)) => {
            let line = crate::text::single_line(&text, limits::NOTIFY_TITLE);
            (!line.is_empty()).then_some(line)
        }
        Some(_) => return Err(given.is_not("title", "text")),
    };
    Ok(Call::NotifyPerson { message, title })
}

fn start(given: &mut Fields) -> Result<Start, Refusal> {
    let start = Start {
        agent: given.agent()?,
        model: given.text("model")?,
        effort: given.text("effort")?,
        title: given.line("title", limits::THREAD_TITLE)?,
        task: given.said("task", limits::MESSAGE)?.unwrap_or_default(),
        forward: match given.pass_on()? {
            Some(true) => Forward::Latest,
            Some(false) => Forward::None,
            None => Forward::IfThereIsOne,
        },
        workplace: match given.word("workplace")?.as_deref() {
            None => None,
            Some("own_copy") => Some(Workplace::OwnCopy),
            Some("project_folder") => Some(Workplace::ProjectFolder),
            Some(_) => {
                return Err(Refusal::new(
                    "workplace is own_copy or project_folder. Leave it out for each folder's own setting.",
                ));
            }
        },
    };
    if start.task.is_empty() && start.forward == Forward::None {
        return Err(threads::Problem::NeedsTask.into());
    }
    Ok(start)
}

fn message(seat: Seat, given: &mut Fields) -> Result<Call, Refusal> {
    let is_coordinator = seat.role == Role::Coordinator;
    let forward = given.pass_on()? == Some(true);
    let project = given.line("project", limits::PROJECT)?;
    let address = given.address();
    if (project.is_some() || address.is_some()) && forward {
        return Err(Refusal::new(
            "The person's messages aren't forwarded to other projects. Say what you need in text, without pass_on.",
        ));
    }
    if forward && !is_coordinator {
        return Err(Refusal::new(
            "Only the coordinator forwards the person's messages.",
        ));
    }
    let is_own_thread = project.is_none() && address.is_none();
    let text = given.said("text", limits::MESSAGE)?.unwrap_or_default();
    if text.is_empty() && !forward {
        return Err(Refusal::new(if is_coordinator && is_own_thread {
            "message_thread needs text (or pass_on \"latest\")."
        } else {
            "message_thread needs text."
        }));
    }
    let to = match (project, address) {
        (Some(_), _) if given.has("thread") => {
            return Err(Refusal::new(
                "Give thread or project, not both. Another project's coordinator hands things to its own threads.",
            ));
        }
        (Some(name), _) => To::Project(name),
        // It has no threads of its own.
        (None, _) if seat.role == Role::Chat => To::Project(String::new()),
        (None, Some(address)) => To::Chat(address),
        (None, None) => To::Thread(given.thread()?),
    };
    Ok(Call::MessageThread { to, text, forward })
}

fn plan(given: &mut Fields) -> Result<Vec<Planned>, Refusal> {
    let list = given.objects("threads")?;
    if list.is_empty() {
        return Err(Refusal::new(
            "propose_threads needs threads: a list of {title, task}.",
        ));
    }
    if list.len() > limits::PLANNED_THREADS {
        return Err(Refusal(format!(
            "At most {} threads in one plan.",
            limits::PLANNED_THREADS
        )));
    }
    let planned = list.into_iter().map(|mut one| {
        let agent = one.agent()?;
        let title = one.line("title", limits::PLANNED_TITLE)?;
        let task = one.asked("task", limits::PLANNED_TASK)?;
        // The card shows it whole, so it is counted in the smallest unit.
        let task = task
            .filter(|task| task.chars().count() <= limits::PLANNED_TASK)
            .ok_or_else(|| {
                Refusal(format!(
                    "Each thread needs a task (at most {} characters in a plan).",
                    limits::PLANNED_TASK
                ))
            })?;
        Ok(Planned {
            agent,
            title: title.unwrap_or_else(|| single_line(&task, limits::PLANNED_TITLE)),
            task,
        })
    });
    planned.collect()
}

fn resolve(given: &mut Fields) -> Result<Call, Refusal> {
    let thread = given.thread()?;
    let stop = given.flag("stop")?;
    if !given.flag("reopen")? {
        return Ok(Call::ResolveThread { thread, stop });
    }
    if stop {
        return Err(Refusal::new(
            "Give reopen or stop, not both: reopen opens a resolved thread, stop ends one at work.",
        ));
    }
    Ok(Call::ReopenThread(thread))
}

pub(crate) const SETUP_KINDS: [&str; 4] = ["tool", "skill", "instructions", "models"];

/// What `with` takes, for one kind or for all.
pub fn setup_fields(kind: Option<&str>) -> String {
    let fields = |kind: &str| match kind {
        "tool" => {
            "tool: name, run (a command or an https address, no key in it), keys (optional: names of environment variables \
             or headers; the person types the values)"
        }
        "skill" => "skill: name, description, text",
        "instructions" => {
            "instructions: text (all of the new text), and the fields of models to ask for both at once"
        }
        _ => "models: coordinator, threads, threads_agent (any of them)",
    };
    let kinds = SETUP_KINDS
        .into_iter()
        .filter(|one| kind.is_none_or(|kind| kind == *one));
    let kinds: Vec<_> = kinds.map(fields).collect();
    format!("`with` takes, for {}.", kinds.join("; for "))
}

fn setup(given: &mut Fields) -> Result<Option<Setup>, Refusal> {
    let kind = given.word("kind")?;
    let with = given.take("with");
    let Some(kind) = kind else {
        // (What is asked for without saying what it is isn't a look at what there is.)
        return match with {
            None => Ok(None),
            Some(Value::Object(with)) if with.is_empty() => Ok(None),
            Some(_) => Err(no_such_kind()),
        };
    };
    let Some(kind) = SETUP_KINDS.into_iter().find(|one| *one == kind) else {
        return Err(no_such_kind());
    };
    let fields = || Refusal(setup_fields(Some(kind)));
    let with = match with {
        Some(Value::Object(with)) => with,
        // Some agents write an object they know no fields of as text.
        Some(Value::String(text)) => serde_json::from_str(&text).map_err(|_| fields())?,
        _ => return Err(fields()),
    };
    let known: &[&str] = match kind {
        "tool" => &["name", "run", "keys"],
        "skill" => &["name", "description", "text"],
        "instructions" => &["text", "coordinator", "threads", "threads_agent"],
        _ => &["coordinator", "threads", "threads_agent"],
    };
    let mut with = Fields {
        tool: given.tool,
        values: with,
    };
    with.values.retain(|_, value| !value.is_null());
    if with.values.is_empty() || with.values.keys().any(|key| !known.contains(&&**key)) {
        return Err(fields());
    }
    Ok(Some(match kind {
        "tool" => new_tool(&mut with)?,
        "skill" => new_skill(&mut with)?,
        "instructions" => Setup::Instructions {
            text: match with.take("text") {
                Some(Value::String(text)) => text.trim().to_owned(),
                _ => return Err(fields()),
            },
            models: models(&mut with)?,
        },
        _ => Setup::Models(models(&mut with)?),
    }))
}

fn no_such_kind() -> Refusal {
    Refusal(format!(
        "kind is one of {}. {}",
        SETUP_KINDS.join(", "),
        setup_fields(None)
    ))
}

fn new_tool(with: &mut Fields) -> Result<Setup, Refusal> {
    let name = with.shown("name")?;
    let run = with.shown("run")?;
    if run.chars().count() > limits::TOOL_TARGET {
        return Err(Refusal(format!(
            "The command is too long (at most {} characters).",
            limits::TOOL_TARGET
        )));
    }
    let list = match with.take("keys") {
        None => Vec::new(),
        Some(Value::Array(list)) => list,
        Some(_) => return Err(with.is_not("keys", "a list of names")),
    };
    let mut keys = Vec::new();
    for one in list {
        let Value::String(one) = one else {
            return Err(with.is_not("keys", "a list of names"));
        };
        with.shows("keys", &one)?;
        let one = one.trim();
        if !one.is_empty() {
            keys.push(one.to_owned());
        }
    }
    Ok(Setup::Tool { name, run, keys })
}

fn new_skill(with: &mut Fields) -> Result<Setup, Refusal> {
    let name = with.shown("name")?;
    let part = |part: &str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|one| one.is_ascii_lowercase() || one.is_ascii_digit())
    };
    if name.len() > 64 || !name.split('-').all(part) {
        return Err(Refusal::new(
            "A skill's name has small letters, digits and dashes, like release-notes.",
        ));
    }
    if name == "aere" || name.starts_with("aere-") {
        return Err(Refusal::new("That name is one of Aere's own skills."));
    }
    let description = with.shown("description")?;
    let is_line = !description.contains(crate::text::breaks_line);
    if description.is_empty() || !is_line || description.chars().count() > limits::SKILL_SUMMARY {
        return Err(Refusal(format!(
            "description says in one line when to use the skill (at most {} characters).",
            limits::SKILL_SUMMARY
        )));
    }
    let text = with.shown("text")?;
    if text.is_empty() || text.chars().count() > limits::SKILL_TEXT {
        return Err(Refusal(format!(
            "text is all the skill says (at most {} characters: the person reads all of it).",
            limits::SKILL_TEXT
        )));
    }
    Ok(Setup::Skill {
        name,
        description,
        text,
    })
}

fn models(with: &mut Fields) -> Result<Models, Refusal> {
    Ok(Models {
        coordinator: with.line("coordinator", limits::ECHO)?,
        threads: with.line("threads", limits::ECHO)?,
        threads_agent: with.line("threads_agent", limits::ECHO)?,
    })
}

fn question(given: &mut Fields) -> Result<PersonQuestion, Refusal> {
    let question = PersonQuestion {
        question: given
            .asked("question", limits::QUESTION)?
            .ok_or_else(|| given.needs("question"))?,
        header: given.line("header", limits::QUESTION_HEADER)?,
        options: given.options()?,
        multi_select: given.flag("multi_select")?,
    };
    if question.options.len() == 1 {
        return Err(Refusal::new(
            "Give two or more choices, or none for an open question.",
        ));
    }
    Ok(question)
}

fn memory(given: &mut Fields) -> Result<Command, Refusal> {
    let command = given.word("command")?.unwrap_or_default();
    if !["view", "create", "str_replace", "delete"].contains(&command.as_str()) {
        return Err(Refusal::new(
            "memory needs command: view, create, str_replace or delete.",
        ));
    }
    let file = memory_file(given.path("path")?.as_deref().unwrap_or_default())?;
    if command == "view" {
        return Ok(Command::View(file));
    }
    let Some(file) = file else {
        return Err(Refusal(format!(
            "{command} works on one note: give path /memories/<note>.md."
        )));
    };
    let most = limits::NOTE_TEXT;
    match command.as_str() {
        "create" => match given.exact("file_text", most)? {
            Some(text) if !text.trim().is_empty() => Ok(Command::Create { file, text }),
            _ => Err(Refusal(format!(
                "create needs file_text: the whole note, starting with\n{}",
                notes::PROJECT_EXAMPLE
            ))),
        },
        "str_replace" => match given.exact("old_str", most)? {
            Some(old) if !old.is_empty() => Ok(Command::Replace {
                file,
                old,
                new: given.exact("new_str", most)?.unwrap_or_default(),
            }),
            _ => Err(Refusal::new("str_replace needs old_str and new_str.")),
        },
        _ => Ok(Command::Delete(file)),
    }
}

/// `/memories`, `/memories/<note>.md`, or the note's bare file name.
fn memory_file(path: &str) -> Result<Option<MemoryFile>, Refusal> {
    let path = path.trim_matches('/');
    if ["", ".", "memories"].contains(&path) {
        return Ok(None);
    }
    let name = path.strip_prefix("memories/").unwrap_or(path);
    if name.contains(['/', '\\']) {
        return Err(Refusal::new(
            "Notes sit right in /memories, with no folders: use /memories/<name>.md.",
        ));
    }
    if names_a_device(name) {
        return Err(Refusal::new(
            "On Windows that name is a device's, not a file's. Pick another.",
        ));
    }
    MemoryFile::named(name).map(Some).ok_or_else(|| {
        Refusal(format!(
            "A note's file name is letters, digits, - or _ and ends in .md (at most {} characters), like \
             /memories/release-flow.md.",
            limits::NOTE_NAME
        ))
    })
}

/// `con.md`: Windows opens the console for it, whatever comes after the dot.
fn names_a_device(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default();
    let stem = stem.to_ascii_uppercase();
    match stem.as_str() {
        "CON" | "PRN" | "AUX" | "NUL" => true,
        _ => {
            let number = stem.strip_prefix("COM").or(stem.strip_prefix("LPT"));
            number.is_some_and(|one| one.len() == 1 && one.as_bytes()[0].is_ascii_digit())
        }
    }
}

fn create(given: &mut Fields) -> Result<Call, Refusal> {
    let title = given.needed_line("title", limits::ARTIFACT_TITLE)?;
    let kind = given.word("kind")?.as_deref().and_then(ArtifactKind::named);
    let Some(kind) = kind else {
        return Err(Refusal::new(
            "kind must be page, design, slides, doc, diagram, image or video.",
        ));
    };
    let based_on = given
        .line("based_on", limits::ECHO)?
        .map(|raw| parse_based_on(&raw))
        .transpose()?;
    let content = given.content()?;
    if content.is_none() && based_on.is_none() {
        return Err(Refusal::new(
            "Give content (the text) or path (a file or folder in your working folder).",
        ));
    }
    if kind == ArtifactKind::Image && matches!(content, Some(Content::Text(_))) {
        return Err(Refusal::new(
            "An image needs path (a PNG, JPEG, WebP or GIF file), not content.",
        ));
    }
    if kind == ArtifactKind::Video && matches!(content, Some(Content::Text(_))) {
        return Err(Refusal::new(
            "A video needs path (an MP4, MOV or WebM file), not content.",
        ));
    }
    Ok(Call::CreateArtifact {
        title,
        kind,
        summary: given
            .line("summary", limits::ARTIFACT_SUMMARY)?
            .unwrap_or_default(),
        content,
        open: given.flag("open")?,
        based_on,
        skip_spec_reason: given.line("skip_spec_reason", limits::SPEC_REASON)?,
    })
}

fn parse_based_on(raw: &str) -> Result<BasedOn, Refusal> {
    let invalid =
        || Refusal::new("based_on must be an artifact id in this project, like a4 or a4@v2.");
    let mut parts = raw.split('@');
    let name = parts.next().unwrap_or_default().trim();
    let digits = name.strip_prefix(['a', 'A']).unwrap_or(name);
    if digits.is_empty() || !digits.bytes().all(|one| one.is_ascii_digit()) {
        return Err(invalid());
    }
    let number: u32 = digits.parse().map_err(|_| invalid())?;
    if number == 0 {
        return Err(invalid());
    }
    let version = match parts.next() {
        None => None,
        Some(raw) => {
            let trimmed = raw.trim();
            let digits = trimmed.strip_prefix(['v', 'V']).unwrap_or(trimmed);
            if digits.is_empty() || !digits.bytes().all(|one| one.is_ascii_digit()) {
                return Err(invalid());
            }
            let version: u32 = digits.parse().map_err(|_| invalid())?;
            if version == 0 {
                return Err(invalid());
            }
            Some(version)
        }
    };
    if parts.next().is_some() {
        return Err(invalid());
    }
    Ok(BasedOn {
        artifact: ArtifactId(number),
        version,
    })
}

fn update(given: &mut Fields) -> Result<Call, Refusal> {
    let artifact = given.artifact()?;
    let note = given.note()?;
    let resolve_comments = given.resolve_comments();
    let content = given.content()?;
    let title = given.line("title", limits::ARTIFACT_TITLE)?;
    let summary = given.line("summary", limits::ARTIFACT_SUMMARY)?;
    if content.is_none() && title.is_none() && summary.is_none() && !resolve_comments.is_present() {
        return Err(Refusal::new(
            "Give content, path, or a new title or summary.",
        ));
    }
    Ok(Call::UpdateArtifact {
        artifact,
        note,
        content,
        file: given.path("file")?,
        title,
        summary,
        resolve_comments,
        skip_spec_reason: given.line("skip_spec_reason", limits::SPEC_REASON)?,
    })
}

fn edit(given: &mut Fields) -> Result<Call, Refusal> {
    let artifact = given.artifact()?;
    let note = given.note()?;
    let list = given.objects("edits")?;
    if list.is_empty() || list.len() > limits::EDITS {
        return Err(Refusal(format!("Give 1 to {} edits.", limits::EDITS)));
    }
    let mut bytes = 0;
    let mut edits = Vec::with_capacity(list.len());
    for (index, mut one) in list.into_iter().enumerate() {
        let old = one.exact("old_text", usize::MAX)?;
        let new = one.exact("new_text", usize::MAX)?;
        let (Some(old), Some(new)) = (old.filter(|old| !old.is_empty()), new) else {
            return Err(Refusal(format!(
                "Edit {}: needs old_text and new_text.",
                index + 1
            )));
        };
        bytes += old.len() + new.len();
        edits.push(Edit { old, new });
    }
    if bytes > limits::ARTIFACT_CONTENT {
        return Err(Refusal::new(
            "The edits are longer together than the 2 MB limit; save the new file and pass its path to update_artifact \
             instead.",
        ));
    }
    let resolve_comments = given.resolve_comments();
    Ok(Call::EditArtifact {
        artifact,
        note,
        file: given.path("file")?,
        edits,
        resolve_comments,
        skip_spec_reason: given.line("skip_spec_reason", limits::SPEC_REASON)?,
    })
}

/// The fields of a call, or of one thing in a list of it. Agents fill in fields they don't need, so `null` and blank text are
/// as good as nothing. A field Aere doesn't know is left alone.
struct Fields {
    tool: &'static str,
    values: Map<String, Value>,
}

impl Fields {
    fn new(tool: &'static str, arguments: Value) -> Result<Self, Refusal> {
        let values = match arguments {
            Value::Null => Map::new(),
            Value::Object(values) => values,
            _ => return Err(Refusal(format!("{tool} takes an object of named fields."))),
        };
        Ok(Self { tool, values })
    }

    fn take(&mut self, key: &str) -> Option<Value> {
        self.values.remove(key).filter(|value| !value.is_null())
    }

    fn has(&self, key: &str) -> bool {
        let is_blank = |value: &Value| match value {
            Value::Null => true,
            Value::String(text) => text.trim().is_empty(),
            _ => false,
        };
        self.values.get(key).is_some_and(|value| !is_blank(value))
    }

    fn is_not(&self, key: &str, what: &str) -> Refusal {
        Refusal(format!("{}: {key} must be {what}.", self.tool))
    }

    fn needs(&self, key: &str) -> Refusal {
        Refusal(format!("{} needs {key}.", self.tool))
    }

    /// Word for word, at most `most` bytes.
    fn exact(&mut self, key: &str, most: usize) -> Result<Option<String>, Refusal> {
        match self.take(key) {
            None => Ok(None),
            Some(Value::String(text)) if text.len() <= most => Ok(Some(text)),
            Some(Value::String(_)) => Err(Refusal(format!(
                "{}: {key} is too long (at most {most} bytes).",
                self.tool
            ))),
            Some(_) => Err(self.is_not(key, "text")),
        }
    }

    /// Text that isn't blank, of any length, without the blanks around it.
    fn text(&mut self, key: &str) -> Result<Option<String>, Refusal> {
        let text = self.exact(key, usize::MAX)?;
        Ok(text
            .map(|text| match text.trim() {
                trimmed if trimmed.len() == text.len() => text,
                trimmed => trimmed.to_owned(),
            })
            .filter(|text| !text.is_empty()))
    }

    /// Words for another agent, or for the person to read, in one or more lines, at most `limit` characters. What doesn't
    /// show in them is left out (marks for writing from right to left, a soft hyphen): who gets them sees what everyone sees.
    fn said(&mut self, key: &str, limit: usize) -> Result<Option<String>, Refusal> {
        let Some(text) = self.text(key)? else {
            return Ok(None);
        };
        if !fits(&text, limit) {
            return Err(Refusal(format!(
                "{}: {key} is too long (at most {limit} characters).",
                self.tool
            )));
        }
        let text = shown(&text).trim().to_owned();
        Ok(Some(text).filter(|text| !text.is_empty()))
    }

    /// The same for a card that the person agrees to, where hidden words are refused. No gap in it pushes the rest out of
    /// sight.
    fn asked(&mut self, key: &str, limit: usize) -> Result<Option<String>, Refusal> {
        if let Some(Value::String(text)) = self.values.get(key) {
            self.shows(key, crate::text::prefix(text, limit))?;
        }
        Ok(self.said(key, limit)?.map(|text| closed_up(&text)))
    }

    /// For a card that the person agrees to, word for word but for the blanks around it. Nothing: empty.
    fn shown(&mut self, key: &str) -> Result<String, Refusal> {
        let text = self.text(key)?.unwrap_or_default();
        self.shows(key, &text)?;
        Ok(text.replace("\r\n", "\n"))
    }

    fn needed_said(&mut self, key: &str, limit: usize) -> Result<String, Refusal> {
        self.said(key, limit)?.ok_or_else(|| self.needs(key))
    }

    /// The same on one line, cut when it is longer than `limit`.
    fn line(&mut self, key: &str, limit: usize) -> Result<Option<String>, Refusal> {
        let Some(text) = self.text(key)? else {
            return Ok(None);
        };
        // What is far past the end is cut off, or has nothing hidden in it once it is on a line.
        let head = crate::text::prefix(&text, limit.saturating_mul(4));
        self.shows(key, head)?;
        let line = single_line(&text, limit);
        Ok(Some(line).filter(|line| !line.is_empty()))
    }

    fn needed_line(&mut self, key: &str, limit: usize) -> Result<String, Refusal> {
        self.line(key, limit)?.ok_or_else(|| self.needs(key))
    }

    /// A person can't agree to, or warn of, what they can't see.
    fn shows(&self, key: &str, text: &str) -> Result<(), Refusal> {
        // (Half of a Windows line's end is fine.)
        match hidden(&text.replace("\r\n", "\n")) {
            None => Ok(()),
            Some(one) => Err(Refusal(format!(
                "{}: {key} has a character that doesn't show (U+{:04X}). Write it in plain text.",
                self.tool,
                u32::from(one)
            ))),
        }
    }

    /// One of a few words, in lower case.
    fn word(&mut self, key: &str) -> Result<Option<String>, Refusal> {
        let word = self.text(key)?;
        Ok(word.map(|word| single_line(&word, limits::ECHO).to_ascii_lowercase()))
    }

    /// A path, or a file's name, as the agent wrote it. Nothing else is checked of it here.
    fn path(&mut self, key: &str) -> Result<Option<String>, Refusal> {
        let path = self.text(key)?;
        match path {
            Some(path) if path.len() > limits::PATH || path.contains(char::is_control) => {
                Err(self.is_not(key, "a file's path"))
            }
            path => Ok(path),
        }
    }

    fn words(&mut self) -> Result<Words, Refusal> {
        let query = self.text("query")?.unwrap_or_default();
        if !fits(&query, limits::QUERY) {
            return Err(Refusal(format!(
                "{}: query is too long (at most {} characters).",
                self.tool,
                limits::QUERY
            )));
        }
        Ok(Words::new(&query))
    }

    fn flag(&mut self, key: &str) -> Result<bool, Refusal> {
        match self.take(key) {
            None => Ok(false),
            Some(Value::Bool(flag)) => Ok(flag),
            Some(_) => Err(self.is_not(key, "true or false")),
        }
    }

    /// Anything below 0 is 0, and what is too big for a number here is the biggest one.
    fn number(&mut self, key: &str) -> Result<Option<usize>, Refusal> {
        match self.take(key) {
            None => Ok(None),
            Some(Value::Number(number)) => Ok(Some(match number.as_u64() {
                Some(number) => usize::try_from(number).unwrap_or(usize::MAX),
                // Below 0, a fraction, or huge: `as` stops at the ends.
                None => number.as_f64().unwrap_or_default() as usize,
            })),
            Some(_) => Err(self.is_not(key, "a number")),
        }
    }

    /// How many of the last ones to show.
    fn last(&mut self, usual: usize, most: usize) -> Result<usize, Refusal> {
        Ok(self.number("last")?.unwrap_or(usual).clamp(1, most))
    }

    /// None: it is left to the project.
    fn agent(&mut self) -> Result<Option<Agent>, Refusal> {
        let Some(name) = self.word("agent")? else {
            return Ok(None);
        };
        let agent = Agent::named(&name).ok_or_else(|| {
            let names = Agent::ALL.map(Agent::name).join(", ");
            Refusal(format!(
                "agent is one of {names}. Leave it out for the project's own."
            ))
        })?;
        Ok(Some(agent))
    }

    /// `pass_on`: true for "latest", false for "none".
    fn pass_on(&mut self) -> Result<Option<bool>, Refusal> {
        match self.word("pass_on")?.as_deref() {
            None => Ok(None),
            Some("latest") => Ok(Some(true)),
            Some("none") => Ok(Some(false)),
            Some(_) => Err(Refusal::new(
                "pass_on is \"latest\" (forward the person's latest message) or \"none\".",
            )),
        }
    }

    fn thread(&mut self) -> Result<ThreadId, Refusal> {
        let Some(id) = self.word("thread")? else {
            return Err(Refusal(format!("{} needs thread (e.g. t2).", self.tool)));
        };
        numbered(&id, 't')
            .map(ThreadId)
            .ok_or_else(|| threads::Problem::NoSuchThread.into())
    }

    /// `thread`, where it is an address.
    fn address(&self) -> Option<ChatAddress> {
        let thread = self.values.get("thread")?.as_str()?;
        ChatAddress::named(thread.trim())
    }

    fn artifact(&mut self) -> Result<ArtifactId, Refusal> {
        let Some(id) = self.word("artifact")? else {
            return Err(Refusal::new(
                "Give artifact: its id, like a4 (list_artifacts shows them).",
            ));
        };
        numbered(&id, 'a')
            .map(ArtifactId)
            .ok_or_else(|| artifacts::Problem::NoSuchArtifact(id).into())
    }

    fn note(&mut self) -> Result<String, Refusal> {
        self.line("note", limits::ARTIFACT_NOTE)?.ok_or_else(|| {
            Refusal(format!(
                "{} needs a short note saying what changed.",
                self.tool
            ))
        })
    }

    fn content(&mut self) -> Result<Option<Content>, Refusal> {
        match (self.has("content"), self.has("path")) {
            (true, true) => Err(Refusal::new("Give content or path, not both.")),
            (_, true) => Ok(self.path("path")?.map(Content::Path)),
            (true, _) => match self.exact("content", usize::MAX)? {
                Some(text) if text.len() > limits::ARTIFACT_CONTENT => Err(Refusal::new(
                    "content is longer than the 2 MB limit; save it to a file and pass path instead.",
                )),
                text => Ok(text.map(Content::Text)),
            },
            _ => Ok(None),
        }
    }

    fn resolve_comments(&mut self) -> ResolveComments {
        let Some(raw) = self.values.remove("resolve_comments") else {
            return ResolveComments::Absent;
        };
        let Some(list) = raw.as_array() else {
            return ResolveComments::Present {
                numbers: Vec::new(),
                invalid: 0,
                not_an_array: true,
            };
        };
        let mut numbers = Vec::new();
        let mut invalid = 0;
        for item in list {
            match item
                .as_u64()
                .and_then(|number| u32::try_from(number).ok())
                .filter(|number| *number > 0)
            {
                Some(number) if !numbers.contains(&number) => numbers.push(number),
                Some(_) => {}
                None => invalid += 1,
            }
        }
        ResolveComments::Present {
            numbers,
            invalid,
            not_an_array: false,
        }
    }

    fn options(&mut self) -> Result<Vec<String>, Refusal> {
        let list = match self.take("options") {
            None => return Ok(Vec::new()),
            Some(Value::Array(list)) => list,
            Some(_) => return Err(self.is_not("options", "a list of texts")),
        };
        let too_much = || {
            Refusal(format!(
                "At most {} choices, each at most {} characters.",
                limits::CHOICES,
                limits::CHOICE
            ))
        };
        let mut options = Vec::new();
        for one in list {
            let Value::String(text) = one else {
                return Err(self.is_not("options", "a list of texts"));
            };
            let text = text.trim();
            if text.is_empty() {
                continue;
            }
            if options.len() == limits::CHOICES || !fits(text, limits::CHOICE) {
                return Err(too_much());
            }
            self.shows("options", text)?;
            let option = single_line(text, limits::CHOICE);
            if options.contains(&option) {
                return Err(Refusal(format!(
                    "{}: two of the options are the same.",
                    self.tool
                )));
            }
            options.push(option);
        }
        Ok(options)
    }

    fn objects(&mut self, key: &str) -> Result<Vec<Self>, Refusal> {
        let list = match self.take(key) {
            None => return Ok(Vec::new()),
            Some(Value::Array(list)) => list,
            Some(_) => return Err(self.is_not(key, "a list of objects")),
        };
        let mut objects = Vec::with_capacity(list.len());
        for one in list {
            let Value::Object(values) = one else {
                return Err(self.is_not(key, "a list of objects"));
            };
            objects.push(Self {
                tool: self.tool,
                values,
            });
        }
        Ok(objects)
    }
}

/// The number of "t2", "2" or " T2 ". The first one is 1.
fn numbered(id: &str, letter: char) -> Option<u32> {
    let digits = id.strip_prefix(letter).unwrap_or(id);
    if !digits.bytes().all(|one| one.is_ascii_digit()) {
        return None; // (`parse` takes "+2")
    }
    digits.parse().ok().filter(|number| *number > 0)
}
