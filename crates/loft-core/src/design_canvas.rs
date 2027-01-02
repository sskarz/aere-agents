// Added for Aere Agents.
//! One design's canvas, open in a page of the daemon's browser
//! (`aere-artifacts/assets/canvas`): what the person changes there, saved one
//! after the other, and what is stored now, shown in it. The page stays while
//! versions come and go, for all windows that look at it. A document that is
//! typed in is the same with less: what changes is its text, and its page
//! (`doc.js` there) has nothing of a canvas's own.
//!
//! The canvas is Aere's own page and no script of a design's runs in it, so
//! what it says comes from the person; it is read as strictly as if it didn't.
//! It says all of it in one line, also that something it was asked for is done
//! ([`told`]): so it is known what the person saw when they changed something.

use crate::unsaved::Unsaved;
use crate::{BusMsg, Core};
use aere_artifacts::{
    DESIGN_FILE, Design, Drawn, Frame, Kind, Look, Maker, Origin, Part, Problem, is_page,
};
use loft_protocol::{
    ArtifactCommentId, CanvasAsk, CanvasMode, CanvasSaid, DesignPart, Event, PageAction, PageId,
    ThreadId,
};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use tokio::sync::{broadcast, mpsc, oneshot};
use uuid::Uuid;

/// How long the canvas has to take what is stored now, and to answer anything
/// else.
const LOADS_WITHIN: Duration = Duration::from_secs(5);
const ANSWERS_WITHIN: Duration = Duration::from_secs(2);
/// How long it has to say what was changed last. (Much that was pasted at once
/// takes a while.)
const SETTLES_WITHIN: Duration = Duration::from_secs(4);
/// How soon it is tried again to save what couldn't be, and the longest between
/// two tries.
const SAVES_AGAIN: Duration = Duration::from_secs(5);
const SAVES_AGAIN_WITHIN: Duration = Duration::from_secs(60);
/// How often it is given what is stored now if it doesn't answer.
const TRIES: u32 = 3;
/// The caret stands still once nothing was typed or clicked for ten seconds: a
/// document that is only open would be four new pictures a second for whoever
/// looks at it, also while they are in another app.
const CARET_RESTS: &str = "{ \
    const look = new CSSStyleSheet(); \
    look.replaceSync(':root.at-rest { caret-animation: manual } :root.at-rest .ca { animation: none }'); \
    document.adoptedStyleSheets = [...document.adoptedStyleSheets, look]; \
    const at = document.documentElement.classList; \
    let rests; \
    const moves = () => { at.remove('at-rest'); clearTimeout(rests); rests = setTimeout(() => at.add('at-rest'), 10_000); }; \
    for (const what of ['keydown', 'input', 'pointerdown', 'focusin']) addEventListener(what, moves, true); \
    } 0";
/// How long what an agent wants said about its frame may be.
const WORDS: usize = 4_000;

/// All that the page of a document says.
const DOC_SAYS: [&str; 10] = [
    "loaded",
    "is",
    "settled",
    "isTooLarge",
    "changed",
    "free",
    "picked",
    "ask",
    "escape",
    "undo",
];

/// What a version is, and how often it was written.
pub(crate) type Shows = (u32, u32);

enum Heard {
    Said(PageId, Value),
    /// Something of the design may be another by now.
    Changed,
    Asked(CanvasAsk),
    /// A comment was made: its note opens.
    Comment(Uuid),
    /// Say what is picked, and which tool it has.
    Say(oneshot::Sender<Vec<CanvasSaid>>),
    /// Tell when all that was changed until now is saved.
    Settle(oneshot::Sender<()>),
    /// Something couldn't be saved a while ago.
    Again,
    /// Nobody looks at it, or the person's keys go elsewhere: what they were
    /// typing counts as it is.
    Left,
    Closed,
}

/// The way to it.
#[derive(Clone)]
pub(crate) struct Canvas {
    heard: mpsc::UnboundedSender<Heard>,
    given: Given,
}

/// What the page was given when it was loaded.
pub(crate) type Given = Arc<Mutex<Option<Shows>>>;

impl Canvas {
    pub(crate) fn of(core: &Arc<Core>, artifact: Uuid, given: Given) -> Self {
        let (heard, hears) = mpsc::unbounded_channel();
        let canvas = Self { heard, given };
        let hand = Hand {
            core: Arc::downgrade(core),
            itself: canvas.heard.downgrade(),
            given: canvas.given.clone(),
            artifact,
            is_doc: false,
            is_slides: false,
            chat: None,
            page: None,
            known: None,
            base: None,
            loading: None,
            loads: 0,
            tries: 0,
            is_behind: false,
            unsaved: Vec::new(),
            is_left_out: false,
            is_aside: false,
            taken: 0,
            is_worth_it: false,
            again: SAVES_AGAIN,
            comments: Value::Null,
            is_working: None,
            settling: Vec::new(),
        };
        tokio::spawn(hand.goes(hears));
        canvas
    }

    /// What is picked, and which tool it has.
    pub(crate) async fn says(&self) -> Vec<CanvasSaid> {
        let (say, said) = oneshot::channel();
        self.hears(Heard::Say(say));
        match tokio::time::timeout(SETTLES_WITHIN, said).await {
            Ok(Ok(said)) => said,
            _ => Vec::new(),
        }
    }

    fn hears(&self, heard: Heard) {
        // (Its page is gone, and all it said is saved.)
        let _ = self.heard.send(heard);
    }

    pub(crate) fn said(&self, page: &PageId, what: Value) {
        self.hears(Heard::Said(page.clone(), what));
    }

    pub(crate) fn changed(&self) {
        self.hears(Heard::Changed);
    }

    pub(crate) fn asked(&self, ask: CanvasAsk) {
        self.hears(Heard::Asked(ask));
    }

    pub(crate) fn comment(&self, id: Uuid) {
        self.hears(Heard::Comment(id));
    }

    pub(crate) fn left(&self) {
        self.hears(Heard::Left);
    }

    pub(crate) fn closed(&self) {
        self.hears(Heard::Closed);
    }

    /// Waits until what the person changed a moment ago is saved.
    pub(crate) async fn settles(&self) {
        let (done, is_done) = oneshot::channel();
        self.hears(Heard::Settle(done));
        // (Until the page has had all, until it said it, and a moment to save it.)
        let within = ANSWERS_WITHIN + SETTLES_WITHIN + ANSWERS_WITHIN;
        let _ = tokio::time::timeout(within, is_done).await;
    }
}

/// What it is given now.
struct Loading {
    number: u64,
    shows: Shows,
    design: Vec<u8>,
    /// With what isn't saved yet, as it was when that many changes were taken.
    unsaved: Option<u64>,
}

struct Hand {
    core: Weak<Core>,
    /// The way to itself, which ends with everybody else's.
    itself: mpsc::WeakUnboundedSender<Heard>,
    given: Given,
    artifact: Uuid,
    /// It is a document, not a design.
    is_doc: bool,
    /// Its frames are slides.
    is_slides: bool,
    /// The one that made it.
    chat: Option<ThreadId>,
    /// `None`: its page isn't there yet.
    page: Option<PageId>,
    /// The stored version it shows, with what was changed on it and saved, and
    /// its `design.json` (or its text).
    known: Option<Shows>,
    base: Option<Vec<u8>>,
    loading: Option<Loading>,
    loads: u64,
    tries: u32,
    /// The person was in the middle of something: it says when they are done.
    is_behind: bool,
    /// What couldn't be saved, oldest first: it is tried again.
    unsaved: Vec<Unsaved>,
    /// The page doesn't show that: it was loaded anew, with what is stored.
    is_left_out: bool,
    /// It is also where the next engine finds it ([`Core::puts_aside`]).
    is_aside: bool,
    /// How many changes were taken.
    taken: u64,
    /// Trying again may help: nothing was refused for what it is.
    is_worth_it: bool,
    again: Duration,
    comments: Value,
    is_working: Option<bool>,
    /// Who waits for the end of what was said before, by number.
    settling: Vec<(u64, oneshot::Sender<()>)>,
}

/// `call`, after which the canvas says `what` in the line of all it says.
fn told(call: &str, what: &str) -> String {
    format!("{call}; aereCanvasHost(JSON.stringify({what})); 0")
}

/// As JavaScript: JSON, without what would end a line of it.
fn js(value: &Value) -> String {
    value
        .to_string()
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

impl Hand {
    async fn goes(mut self, mut hears: mpsc::UnboundedReceiver<Heard>) {
        // Only while its agent is at it: that it ended is told nowhere else.
        let mut news: Option<broadcast::Receiver<BusMsg>> = None;
        loop {
            let heard = tokio::select! {
                heard = hears.recv() => heard,
                () = turn_ends(&mut news, self.chat.as_ref()) => Some(Heard::Changed),
                () = tokio::time::sleep(self.again), if self.is_worth_it && !self.unsaved.is_empty() => Some(Heard::Again),
            };
            let Some(core) = self.core.upgrade() else {
                return;
            };
            // (Before it is looked whether its agent is at it.)
            news = news.or_else(|| Some(core.subscribe()));
            match heard {
                None | Some(Heard::Closed) => {
                    self.ends(&core).await;
                    return;
                }
                Some(Heard::Said(page, what)) => self.hear(&core, page, what).await,
                Some(Heard::Changed) => self.follow(&core).await,
                Some(Heard::Asked(ask)) => self.ask(&core, ask).await,
                Some(Heard::Comment(id)) => {
                    self.tell_comments(&core).await;
                    let id = js(&id.to_string().into());
                    self.call(&core, format!("aereCanvas.openComment({id})"))
                        .await;
                }
                Some(Heard::Settle(done)) => self.settle(&core, done).await,
                Some(Heard::Again) => {
                    self.again = (self.again * 2).min(SAVES_AGAIN_WITHIN);
                    // (That it can't be saved yet was said.)
                    if let Some(why) = self.save(&core).await
                        && !self.is_worth_it
                    {
                        self.gives_up(&core, why).await;
                    }
                }
                Some(Heard::Say(say)) => {
                    let _ = say.send(self.says(&core).await);
                }
                Some(Heard::Left) => self.rests(&core).await,
            }
            news = news.filter(|_| self.is_working == Some(true));
        }
    }

    async fn ends(&mut self, core: &Arc<Core>) {
        self.save(core).await;
        self.settling.clear();
        let is_open_again = {
            let mut open = crate::lock(&core.shelf.canvases);
            let itself = self.itself.upgrade();
            let is_its = |open: &Canvas| itself.is_some_and(|it| it.same_channel(&open.heard));
            if open.get(&self.artifact).is_some_and(is_its) {
                open.remove(&self.artifact);
            }
            open.contains_key(&self.artifact)
        };
        // (That one waits for this one's end, and goes on with what is aside.)
        if is_open_again {
            return;
        }
        core.ends_sitting(self.artifact).await;
        if self.is_worth_it {
            core.tries_aside();
        }
    }

    async fn call_within(&self, core: &Arc<Core>, call: String, within: Duration) -> Option<Value> {
        let page = self.page.as_ref()?;
        core.pages.ask_canvas(page, call, within).await
    }

    async fn call(&self, core: &Arc<Core>, call: String) -> Option<Value> {
        self.call_within(core, call, ANSWERS_WITHIN).await
    }

    fn tell(&self, core: &Arc<Core>, said: CanvasSaid) {
        if let Some(page) = &self.page {
            core.pages.tell_viewer(page, PageAction::Canvas { said });
        }
    }

    // What it says.

    async fn hear(&mut self, core: &Arc<Core>, page: PageId, what: Value) {
        let Some(what) = what.as_object() else {
            return;
        };
        if what.contains_key("ready") {
            return self
                .begins(core, page, &what["ready"], what.get("design"))
                .await;
        }
        if self.page.as_ref() != Some(&page) {
            return;
        }
        if self.is_doc && !what.keys().all(|key| DOC_SAYS.contains(&&**key)) {
            return;
        }
        if let Some(number) = what.get("loaded").and_then(Value::as_u64) {
            return self
                .loaded(core, number, what.get("is") == Some(&true.into()))
                .await;
        }
        if let Some(number) = what.get("settled").and_then(Value::as_u64) {
            self.save(core).await;
            let (done, waits) = std::mem::take(&mut self.settling)
                .into_iter()
                .partition(|(at, _)| *at <= number);
            self.settling = waits;
            for (_, done) in Vec::from_iter::<Vec<_>>(done) {
                let _ = done.send(());
            }
            return;
        }
        if what.contains_key("isTooLarge") {
            let text = "That change is too large to be saved.".to_owned();
            return self.tell(core, CanvasSaid::Problem { text });
        }
        if let Some(changed) = what.get("changed") {
            return self.take(core, changed).await;
        }
        if what.contains_key("free") {
            self.is_behind = false;
            return self.follow(core).await;
        }
        if let Some(frame) = what.get("playing").and_then(Value::as_str) {
            return self.play(core, frame).await;
        }
        if let Some(play) = what.get("play") {
            return self.settle_and_play(core, play["frame"].as_str()).await;
        }
        for said in self.for_the_person(core, what).await {
            self.tell(core, said);
        }
    }

    /// What the window has to do with it.
    async fn for_the_person(
        &self,
        core: &Arc<Core>,
        what: &serde_json::Map<String, Value>,
    ) -> Vec<CanvasSaid> {
        let id = self.artifact;
        let handle = match core.on_shelf(move |all| all.look(id)).await {
            Ok(Look::Here(artifact)) => artifact.handle(),
            _ => return Vec::new(),
        };
        let part = |told: &Value| {
            let part = Part::from_canvas(told)?;
            Some(DesignPart {
                line: part.line(&handle),
                file: (!part.file.is_empty()).then_some(part.file),
                frame: (!part.frame_name.is_empty()).then_some(part.frame_name),
                name: part.name,
            })
        };
        let words = |told: &Value| {
            let text = told.as_str()?.trim();
            let text = &text[..text.floor_char_boundary(WORDS)];
            (!text.is_empty()).then(|| text.to_owned())
        };
        let mut said = Vec::new();
        if let Some(picked) = what.get("picked") {
            said.push(CanvasSaid::Picked { part: part(picked) });
        }
        if let Some(tool) = what.get("tool") {
            said.push(CanvasSaid::Tool {
                is_comment: tool == "comment",
            });
        }
        if let Some(mode) = what
            .get("mode")
            .and_then(Value::as_str)
            .and_then(CanvasMode::parse)
        {
            said.push(CanvasSaid::Mode { mode });
        }
        if let Some(raw_page) = what.get("page").and_then(Value::as_str)
            && let Some(base) = self.base.as_deref()
        {
            let design = Design::read(base);
            if design.shows_page_tabs() && design.pages.iter().any(|p| p == raw_page) {
                said.push(CanvasSaid::Page {
                    page: Some(raw_page.to_owned()),
                    pages: design.pages,
                });
            }
        }
        if let Some(zoom) = what.get("zoom").and_then(parse_canvas_zoom) {
            said.push(CanvasSaid::Zoom { zoom });
        }
        if let Some(count) = what.get("dials").and_then(Value::as_u64) {
            said.push(CanvasSaid::Dials {
                count: count.min(24) as usize,
            });
        }
        if let Some(history) = what.get("undo") {
            said.push(CanvasSaid::History {
                can_undo: history.get("canUndo") == Some(&Value::Bool(true)),
                can_redo: history.get("canRedo") == Some(&Value::Bool(true)),
            });
        }
        if what.contains_key("escape") {
            said.push(CanvasSaid::Escape);
        }
        if let Some(ask) = what.get("ask") {
            said.push(CanvasSaid::Ask {
                part: part(ask),
                text: words(&ask["text"]),
            });
        }
        if let Some(fix) = what.get("fix")
            && let Some(problem) = words(&fix["problem"])
        {
            let frame =
                json!({ "name": fix["name"], "frameName": fix["name"], "file": fix["file"] });
            let problem = aere_artifacts::title_line(&problem);
            let thing = if self.is_slides { "slide" } else { "frame" };
            said.push(CanvasSaid::Ask {
                part: part(&frame),
                text: Some(format!("Fix this {thing}: {problem}.")),
            });
        }
        if let Some(comment) = what.get("comment") {
            let its = |key: &str| {
                let id = Uuid::parse_str(comment[key].as_str()?).ok()?;
                Some(ArtifactCommentId(id.to_string()))
            };
            if let Some(id) = its("resolve") {
                said.push(CanvasSaid::ResolveComment { id });
            } else if let Some(id) = its("send") {
                said.push(CanvasSaid::SendComment { id });
            } else if let Some(anchor) = aere_artifacts::Anchor::on_design(comment)
                && let Some(text) = words(&comment["text"])
            {
                said.push(CanvasSaid::Comment {
                    anchor: anchor.to_value(),
                    text,
                });
            }
        }
        said
    }

    /// The canvas is there, with what it was given.
    async fn begins(
        &mut self,
        core: &Arc<Core>,
        page: PageId,
        is_ready: &Value,
        design: Option<&Value>,
    ) {
        // (One that was closed meanwhile takes the place of nobody: the page after it waits for this one.)
        if is_ready != &Value::Bool(true) || core.pages.artifact_shown(&page).is_err() {
            return;
        }
        self.page = Some(page);
        self.known = *crate::lock(&self.given);
        self.base = design.and_then(Value::as_str).map(|text| text.into());
        (self.loading, self.is_behind, self.tries) = (None, false, 0);
        if let Some(heard) = self.itself.upgrade() {
            let given = self.given.clone();
            let canvas = Canvas { heard, given };
            let itself = canvas.heard.clone();
            let before = crate::lock(&core.shelf.canvases).insert(self.artifact, canvas);
            // The page before may be closed and still be saving. What it can't save is this one's.
            if let Some(before) = before.filter(|before| !before.heard.same_channel(&itself)) {
                before.closed();
                before.heard.closed().await;
            }
        }
        (self.comments, self.is_working) = (Value::Null, None);
        let id = self.artifact;
        // What its last page, or the engine before, couldn't save.
        if self.unsaved.is_empty() {
            let _alone = core.saves_alone(id).await;
            self.unsaved = core.unsaved_of(id).await;
            self.is_aside = !self.unsaved.is_empty();
        }
        self.is_left_out = !self.unsaved.is_empty();
        let what = core.on_shelf(move |all| {
            let Look::Here(artifact) = all.look(id)? else {
                return Ok((Kind::Design, json!({})));
            };
            if artifact.kind == Kind::Doc {
                let shown = all.show(id, artifact.latest, Origin::Web)?;
                let state = shown.map(|shown| all.doc_state(&shown)).transpose()?;
                let state = state.flatten().unwrap_or_default();
                return Ok((
                    artifact.kind,
                    json!({ "canEdit": state["canEdit"], "isTheirs": true }),
                ));
            }
            let state = json!({
                "canEdit": true,
                "isStill": false,
                "isTheirs": true,
            });
            Ok((artifact.kind, state))
        });
        let state = match what.await {
            Ok((kind, state)) => {
                (self.is_doc, self.is_slides) = (kind == Kind::Doc, kind == Kind::Slides);
                state
            }
            Err(why) => return tracing::warn!(%why, "a design can't be changed"),
        };
        self.call(core, format!("aereCanvas.load({})", js(&state)))
            .await;
        self.publish_pages(core).await;
        self.call(core, CARET_RESTS.to_owned()).await;
        if self.is_left_out {
            self.save_left_out(core).await;
        }
        self.follow(core).await;
    }

    // What was changed on it.

    async fn take(&mut self, core: &Arc<Core>, changed: &Value) {
        let (Some(design), Some(told)) = (changed["design"].as_str(), changed["files"].as_object())
        else {
            return;
        };
        let files = told.iter().filter(|(name, _)| is_page(name));
        let files = files.filter_map(|(name, page)| match page {
            Value::String(page) => {
                let page = aere_artifacts::from_canvas(page, Origin::Web).into_bytes();
                Some((name.clone(), Some(page)))
            }
            Value::Null => Some((name.clone(), None)),
            _ => None,
        });
        let next = Unsaved {
            drawn: Drawn {
                design: design.as_bytes().to_vec(),
                files: files.collect(),
            },
            steps: changed["steps"].as_i64().unwrap_or(1),
            base: self.base.replace(design.as_bytes().to_vec()),
            shown: self.known,
        };
        self.taken += 1;
        match self.unsaved.last_mut() {
            Some(last) if next.base.as_ref() == Some(&last.drawn.design) => last.then(next),
            _ => self.unsaved.push(next),
        }
        self.save_or_say(core).await;
    }

    /// What the page doesn't show. The store won't ever take what it refuses
    /// (it is too large), and the page couldn't show it on what is stored: it
    /// goes where the person can get at it.
    async fn save_left_out(&mut self, core: &Arc<Core>) {
        match self.save(core).await {
            Some(why) if !self.is_worth_it => self.gives_up(core, why).await,
            Some(why) => self.say_kept(core, why),
            None => {}
        }
    }

    /// It is never saved.
    async fn gives_up(&mut self, core: &Arc<Core>, why: Problem) {
        // (The page has it: the person can make it smaller, or copy it.)
        if !self.is_left_out {
            return self.say_kept(core, why);
        }
        let Some(folder) = core.gives_up(self.artifact, &self.unsaved).await else {
            return self.say_kept(core, why);
        };
        self.unsaved.clear();
        (self.is_left_out, self.is_aside) = (false, false);
        let why = crate::project_artifacts::for_person(why).message;
        let folder = folder.display();
        let text = format!("{why} What you changed last is in {folder}.");
        self.tell(core, CanvasSaid::Problem { text });
    }

    fn say_kept(&self, core: &Arc<Core>, why: Problem) {
        let why = crate::project_artifacts::for_person(why).message;
        let then = match self.is_worth_it {
            true => "Aere keeps what you changed and tries again.",
            false => "What you changed last isn’t saved.",
        };
        let text = format!("{why} {then}");
        self.tell(core, CanvasSaid::Problem { text });
    }

    async fn save_or_say(&mut self, core: &Arc<Core>) {
        if let Some(why) = self.save(core).await {
            self.say_kept(core, why);
        }
    }

    /// What of it can't be saved is kept, and why it can't is given back.
    async fn save(&mut self, core: &Arc<Core>) -> Option<Problem> {
        let id = self.artifact;
        let mut problem = None;
        let _alone = core.saves_alone(id).await;
        self.is_worth_it = false;
        let changes = std::mem::take(&mut self.unsaved);
        if changes.is_empty() {
            return None;
        }
        for change in changes {
            // (One after the other: an older one never comes after a newer.)
            if self.is_worth_it {
                self.unsaved.push(change);
                continue;
            }
            let change = Arc::new(change);
            match core.draws(id, change.clone()).await {
                Ok(drew) => {
                    if drew.is_alone && !self.is_left_out {
                        self.known = Some(drew.shows);
                    }
                    if let Ok(project) = core.project_of_place(drew.saved.artifact().place) {
                        // (It hears of that itself, and shows what others did.)
                        core.artifact_changed(&project.id, id);
                    }
                }
                Err(why) => {
                    self.unsaved.push(Arc::unwrap_or_clone(change));
                    self.is_worth_it = crate::unsaved::is_worth_it(&why);
                    problem = Some(why);
                }
            }
        }
        if problem.is_some() {
            core.puts_aside(id, self.unsaved.clone()).await;
            self.is_aside = true;
        } else {
            self.again = SAVES_AGAIN;
            if std::mem::take(&mut self.is_aside) {
                core.forgets_aside(id).await;
            }
        }
        problem
    }

    // What is stored now.

    /// Shows it, once all that was changed here is in it. Nothing flashes, and
    /// what is picked stays picked.
    async fn follow(&mut self, core: &Arc<Core>) {
        if self.page.is_none() {
            return;
        }
        let id = self.artifact;
        let chat = match core.on_shelf(move |all| all.look(id)).await {
            Ok(Look::Here(artifact)) => ThreadId(artifact.chat.to_string()),
            _ => return,
        };
        self.chat = Some(chat.clone());
        let turn = core.busy_turn(&chat);
        let agent = core.load_thread(&chat).map(|chat| chat.harness);
        let known = self.known;
        let now = core.on_shelf(move |all| {
            let Look::Here(artifact) = all.look(id)? else {
                return Ok(None);
            };
            let maker = Maker {
                place: artifact.place,
                chat: artifact.chat,
                label: artifact.made_by.clone(),
                agent: agent.map_or_else(|_| artifact.agent.clone(), |agent| agent.0),
                earlier: Vec::new(),
                turn_ms: turn,
            };
            let is_working = turn.is_some() && all.is_drawn_by(&artifact, &maker);
            let shows = all.shows(id)?;
            let state = if known == Some(shows) {
                None
            } else {
                let shown = all.show(id, artifact.latest, Origin::Web)?;
                if artifact.kind == Kind::Doc {
                    let state = shown.map(|shown| all.doc_state(&shown)).transpose()?;
                    state.flatten().map(|state| {
                        let text = state["design"].as_str().unwrap_or_default();
                        (state.clone(), text.as_bytes().to_vec())
                    })
                } else {
                    let state = shown.map(|shown| all.canvas_state(&shown)).transpose()?;
                    let state = state
                        .flatten()
                        .map(|state| json!({ "files": state["files"], "design": state["design"] }));
                    state.zip(all.file(id, artifact.latest, DESIGN_FILE)?)
                }
            };
            Ok(Some((shows, is_working, state)))
        });
        let (shows, is_working, state) = match now.await {
            Ok(Some(now)) => now,
            Ok(None) => return,
            Err(why) => return tracing::warn!(%why, "a design's canvas shows what was before"),
        };
        if !self.is_doc && self.is_working != Some(is_working) {
            self.is_working = Some(is_working);
            let call = format!("aereCanvas.load({{ isWorking: {is_working} }})");
            self.call(core, call).await;
        }
        self.tell_comments(core).await;
        if self.loading.is_some() || self.is_behind {
            return;
        }
        let (state, mut loading) = if self.is_left_out && !self.unsaved.is_empty() {
            let Some(with_it) = self.with_unsaved(core).await else {
                return;
            };
            with_it
        } else if let Some((state, design)) = state.filter(|_| self.unsaved.is_empty()) {
            let loading = Loading {
                number: 0,
                shows,
                design,
                unsaved: None,
            };
            (state, loading)
        } else {
            return;
        };
        self.loads += 1;
        let number = self.loads;
        loading.number = number;
        self.loading = Some(loading);
        // (A change that wasn't told yet is told first, and saved on top of this.)
        let call = told(
            &format!("const is = aereCanvas.load({})", js(&state)),
            &format!("{{ loaded: {number}, is }}"),
        );
        let answer = self.call_within(core, format!("{{ {call} }}"), LOADS_WITHIN);
        if answer.await.is_none() {
            // No answer: once or twice more.
            self.loading = None;
            self.tries += 1;
            if self.tries < TRIES {
                self.looks_again();
            }
        }
    }

    /// What is stored now with what isn't saved yet, which is one change of it
    /// from here on.
    async fn with_unsaved(&mut self, core: &Arc<Core>) -> Option<(Value, Loading)> {
        let (id, unsaved) = (self.artifact, self.unsaved.clone());
        let drafted = core.on_shelf(move |all| {
            let changes: Vec<_> = (unsaved.iter())
                .map(|one| (&one.drawn, one.base.as_deref()))
                .collect();
            all.drafted(id, &changes)
        });
        let drafted = match drafted.await {
            Ok(drafted) => drafted?,
            Err(why) => {
                tracing::debug!(%why, "what isn't saved can't be shown");
                return None;
            }
        };
        let loading = Loading {
            number: 0,
            shows: drafted.shows,
            design: drafted.drawn.design.clone(),
            unsaved: Some(self.taken),
        };
        self.unsaved = vec![Unsaved {
            drawn: drafted.drawn,
            steps: self.unsaved.iter().map(|one| one.steps).sum(),
            base: Some(drafted.base),
            shown: Some(drafted.shows),
        }];
        let state = match self.is_doc {
            true => drafted.state,
            false => json!({
                "files": drafted.state["files"],
                "design": drafted.state["design"],
            }),
        };
        Some((state, loading))
    }

    /// Publishes the current `design.json` page tab list (including an empty list when tabs are
    /// removed or fewer than two remain) together with the browser's actual active tab so viewer
    /// toolbars never desynchronize across live reloads.
    async fn publish_pages(&self, core: &Arc<Core>) {
        if self.is_doc || self.is_slides {
            return;
        }
        let parsed = self.base.as_deref().map(Design::read).unwrap_or_default();
        if parsed.shows_page_tabs() {
            let current = self
                .call(core, "(aereCanvas.view().page ?? null)".to_owned())
                .await;
            let active =
                active_page_after_reload(&parsed.pages, current.as_ref().and_then(Value::as_str));
            self.tell(
                core,
                CanvasSaid::Page {
                    page: active,
                    pages: parsed.pages,
                },
            );
        } else {
            self.tell(
                core,
                CanvasSaid::Page {
                    page: None,
                    pages: Vec::new(),
                },
            );
        }
    }

    /// Whether it took what it was given.
    async fn loaded(&mut self, core: &Arc<Core>, number: u64, is_shown: bool) {
        let Some(loading) = self.loading.take_if(|loading| loading.number == number) else {
            return;
        };
        self.tries = 0;
        if is_shown {
            // (What was taken meanwhile the page said before it showed this.)
            self.is_left_out = !self.unsaved.is_empty() && loading.unsaved != Some(self.taken);
            self.known = Some(loading.shows);
            self.base = Some(loading.design);
            self.publish_pages(core).await;
            // (Something else may have come meanwhile.)
            self.looks_again();
        } else {
            self.is_behind = true;
        }
    }

    fn looks_again(&self) {
        if let Some(itself) = self.itself.upgrade() {
            let _ = itself.send(Heard::Changed);
        }
    }

    async fn tell_comments(&mut self, core: &Arc<Core>) {
        // (The window has a document's.)
        if self.is_doc {
            return;
        }
        let id = self.artifact;
        let comments = core.on_shelf(move |all| Ok(aere_artifacts::for_canvas(&all.comments(id)?)));
        let Ok(comments) = comments.await else {
            return;
        };
        if comments != self.comments {
            let call = format!("aereCanvas.comments({})", js(&comments));
            self.comments = comments;
            self.call(core, call).await;
        }
    }

    // What it is asked.

    async fn ask(&mut self, core: &Arc<Core>, ask: CanvasAsk) {
        // (Its page has no tools, and the window sees to everything else.)
        if self.is_doc && !matches!(ask, CanvasAsk::DropPick | CanvasAsk::Rest) {
            return;
        }
        let call = match ask {
            CanvasAsk::DropPick => "aereCanvas.dropPick()",
            CanvasAsk::Slide { file } => return self.goes_to(core, &file).await,
            CanvasAsk::Zoom { by: 0 } => "aereCanvas.fit()",
            CanvasAsk::Zoom { by } if by > 0 => "aereCanvas.zoom(1.25)",
            CanvasAsk::Zoom { .. } => "aereCanvas.zoom(0.8)",
            CanvasAsk::ZoomTo { percent } => {
                let percent = percent.clamp(3, 400);
                let call = format!("aereCanvas.zoomTo({percent})");
                self.call(core, call).await;
                return;
            }
            CanvasAsk::Dials => "aereCanvas.panel('dials')",
            // (The one it has takes the tool away again.)
            CanvasAsk::Tool { is_comment: true } => "aereCanvas.tool('comment')",
            CanvasAsk::Tool { is_comment: false } => "aereCanvas.tool('select')",
            CanvasAsk::Mode { mode } => {
                let call = format!("aereCanvas.setMode('{}')", mode.as_str());
                let _ = self.call(core, call).await;
                return;
            }
            CanvasAsk::Page { page } => {
                let is_known = self
                    .base
                    .as_deref()
                    .map(Design::read)
                    .is_some_and(|d| d.shows_page_tabs() && d.pages.iter().any(|p| p == &page));
                if !is_known {
                    return;
                }
                let call = format!("aereCanvas.setPage({})", js(&Value::from(page)));
                let _ = self.call(core, call).await;
                return;
            }
            CanvasAsk::Play => return self.settle_and_play(core, None).await,
            CanvasAsk::Copy { is_cut: false } => return self.key(core, "c").await,
            CanvasAsk::Copy { is_cut: true } => return self.key(core, "x").await,
            CanvasAsk::Paste => return self.key(core, "v").await,
            CanvasAsk::Undo => "aereCanvas.undo()",
            CanvasAsk::Redo => "aereCanvas.redo()",
            CanvasAsk::Rest => return self.rests(core).await,
            // (Whoever asks is answered: [`Canvas::says`].)
            CanvasAsk::Say => return,
        };
        self.call(core, call.to_owned()).await;
    }

    /// ⌘ and `key`, for the canvas alone: the browser doesn't do anything of
    /// its own then, and has another clipboard. Where the person writes, the
    /// window sees to it.
    async fn key(&self, core: &Arc<Core>, key: &str) {
        let call = format!(
            "document.activeElement?.dispatchEvent(new KeyboardEvent('keydown', \
             {{ key: '{key}', metaKey: true, ctrlKey: true, bubbles: true, cancelable: true }})); 0"
        );
        self.call(core, call).await;
    }

    async fn says(&self, core: &Arc<Core>) -> Vec<CanvasSaid> {
        if self.is_doc {
            // (It can't be asked: what is picked in it is told when it is.)
            self.call(core, "aereCanvas.dropPick(); 0".to_owned()).await;
            return Vec::new();
        }
        let call = "({ picked: aereCanvas.change() || null, tool: canvas.tool, mode: canvas.mode, page: canvas.page || null, zoom: canvas.zoom, dials: aereCanvas.dials(), undo: { canUndo: canvas.past.length > 0, canRedo: canvas.next.length > 0 } })";
        match self.call(core, call.to_owned()).await {
            Some(Value::Object(now)) => self.for_the_person(core, &now).await,
            _ => Vec::new(),
        }
    }

    /// (The page can't see that the keys went elsewhere. What it was given
    /// meanwhile waits for that.)
    async fn rests(&self, core: &Arc<Core>) {
        let call = "aereCanvas.flush(); document.activeElement?.blur(); 0";
        self.call(core, call.to_owned()).await;
    }

    async fn settle(&mut self, core: &Arc<Core>, done: oneshot::Sender<()>) {
        if self.page.is_none() {
            return;
        }
        self.loads += 1;
        self.settling.push((self.loads, done));
        let call = told(
            "aereCanvas.flush()",
            &format!("{{ settled: {} }}", self.loads),
        );
        // (What was typed a moment ago may still be on its way to the page.)
        if let Some(page) = &self.page {
            let had = core.pages.inputs_done(page);
            let _ = tokio::time::timeout(ANSWERS_WITHIN, had).await;
        }
        let answered = self.call_within(core, call, SETTLES_WITHIN).await;
        if answered.is_none() {
            self.settling.clear();
        }
    }

    /// `frame`: its id. `None`: the one that is picked, or the slide that is
    /// shown.
    async fn settle_and_play(&mut self, core: &Arc<Core>, frame: Option<&str>) {
        let frame = match frame {
            Some(frame) => js(&frame.into()),
            None if self.is_slides => "(aereCanvas.view().slide ?? '')".to_owned(),
            None => "((pick) => pick && ['frame', 'thing'].includes(pick.kind) ? pick.id : '')\
                     (aereCanvas.view().pick)"
                .to_owned(),
        };
        let call = told("aereCanvas.flush()", &format!("{{ playing: {frame} }}"));
        self.call(core, call).await;
    }

    async fn frames(&self, core: &Arc<Core>) -> Vec<Frame> {
        let id = self.artifact;
        let design = core.on_shelf(move |all| {
            let latest = all.shows(id)?.0;
            all.file(id, latest, DESIGN_FILE)
        });
        Design::read(&design.await.ok().flatten().unwrap_or_default()).frames
    }

    /// Shows the slide that the person ended at. (One that is gone by now:
    /// the canvas stays where it is.)
    async fn goes_to(&self, core: &Arc<Core>, file: &str) {
        let frames = self.frames(core).await;
        if let Some(slide) = frames.iter().find(|one| one.file == file) {
            self.call(core, to_slide(&slide.id)).await;
        }
    }

    /// One that isn't there: the first.
    async fn play(&mut self, core: &Arc<Core>, frame: &str) {
        let frames = self.frames(core).await;
        let found = frames.iter().find(|one| one.id == frame).or(frames.first());
        if let Some(found) = found {
            self.tell(
                core,
                CanvasSaid::Play {
                    file: found.file.clone(),
                    width: found.width as u32,
                },
            );
        }
    }
}

/// Shows the slide with that id.
pub(crate) fn to_slide(id: &str) -> String {
    let id = js(&id.into());
    format!(
        "aereCanvas.load({{ view: {{ ...aereCanvas.view(), slide: {id}, isFitted: true }} }}); 0"
    )
}

/// Picks the active page tab after a live reload: preserves the browser's current tab if it
/// still exists in `pages`, otherwise falls back to the first tab (or `None` when fewer than 2).
fn active_page_after_reload(pages: &[String], current: Option<&str>) -> Option<String> {
    if pages.len() < 2 {
        return None;
    }
    if let Some(current) = current
        && pages.iter().any(|p| p == current)
    {
        return Some(current.to_owned());
    }
    pages.first().cloned()
}

/// Waits until a turn of `chat`'s ended.
async fn turn_ends(news: &mut Option<broadcast::Receiver<BusMsg>>, chat: Option<&ThreadId>) {
    let (Some(news), Some(chat)) = (news, chat) else {
        return std::future::pending().await;
    };
    loop {
        match news.recv().await {
            Ok(BusMsg::Event(event)) => {
                if let Event::TurnUpdated { turn } = &event.event
                    && turn.thread_id == *chat
                    && turn.status != loft_protocol::TurnStatus::Running
                {
                    return;
                }
            }
            Ok(_) => {}
            // (Too much happened to have seen it all.)
            Err(broadcast::error::RecvError::Lagged(_)) => return,
            Err(broadcast::error::RecvError::Closed) => std::future::pending().await,
        }
    }
}

/// Parses a finite, positive canvas zoom factor from untrusted canvas JS output,
/// matching the canvas's zoom bounds (`0.03..=4.0`).
fn parse_canvas_zoom(value: &Value) -> Option<f32> {
    let zoom = value.as_f64()? as f32;
    (zoom.is_finite() && zoom > 0.).then(|| zoom.clamp(0.03, 4.0))
}

#[cfg(test)]
mod tests {
    use super::{active_page_after_reload, parse_canvas_zoom};
    use serde_json::json;

    #[test]
    fn parse_canvas_zoom_clamps_and_rejects_invalid() {
        assert_eq!(parse_canvas_zoom(&json!(1.0)), Some(1.0));
        assert_eq!(parse_canvas_zoom(&json!(1.25)), Some(1.25));
        assert_eq!(parse_canvas_zoom(&json!(0.001)), Some(0.03));
        assert_eq!(parse_canvas_zoom(&json!(99.0)), Some(4.0));
        assert_eq!(parse_canvas_zoom(&json!(0.0)), None);
        assert_eq!(parse_canvas_zoom(&json!(-1.0)), None);
        assert_eq!(parse_canvas_zoom(&json!("1.0")), None);
        assert_eq!(parse_canvas_zoom(&json!(null)), None);
    }

    #[test]
    fn active_page_after_reload_preserves_valid_tab_and_falls_back_cleanly() {
        let pages = vec!["Mac".to_owned(), "iPhone".to_owned(), "Rust".to_owned()];
        // Second tab survives reload -> stays selected.
        assert_eq!(
            active_page_after_reload(&pages, Some("iPhone")).as_deref(),
            Some("iPhone")
        );
        // Removed tab -> falls back to first tab.
        assert_eq!(
            active_page_after_reload(&pages, Some("Removed")).as_deref(),
            Some("Mac")
        );
        // No browser selection -> first tab.
        assert_eq!(
            active_page_after_reload(&pages, None).as_deref(),
            Some("Mac")
        );
        // Fewer than two tabs -> None.
        assert_eq!(
            active_page_after_reload(&["Only".to_owned()], Some("Only")),
            None
        );
    }
}
