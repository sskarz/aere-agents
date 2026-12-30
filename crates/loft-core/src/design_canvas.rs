// Added for Aere Agents.
//! One design's canvas, open in a page of the daemon's browser
//! (`aere-artifacts/assets/canvas`): what the person changes there, saved one
//! after the other, and what is stored now, shown in it. The page stays while
//! versions come and go, for all windows that look at it.
//!
//! The canvas is Aere's own page and no script of a design's runs in it, so
//! what it says comes from the person; it is read as strictly as if it didn't.
//! It says all of it in one line, also that something it was asked for is done
//! ([`told`]): so it is known what the person saw when they changed something.

use crate::{BusMsg, Core};
use aere_artifacts::{DESIGN_FILE, Design, Drawn, Look, Maker, Origin, Part, is_page};
use loft_protocol::{
    ArtifactCommentId, CanvasAsk, CanvasSaid, DesignPart, Event, PageAction, PageId, ThreadId,
};
use loft_store::now_ms;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use tokio::sync::{broadcast, mpsc, oneshot};
use uuid::Uuid;

/// How long the canvas has to take what is stored now, and to answer anything
/// else.
const LOADS_WITHIN: Duration = Duration::from_secs(5);
const ANSWERS_WITHIN: Duration = Duration::from_secs(2);
/// How long whoever needs what was changed last waits for it.
const SETTLES_WITHIN: Duration = Duration::from_secs(4);
/// How often it is given what is stored now if it doesn't answer.
const TRIES: u32 = 3;
/// How long what an agent wants said about its frame may be.
const WORDS: usize = 4_000;

/// What a version is, and how often it was written.
pub(crate) type Shows = (u32, u32);

enum Heard {
    Said(PageId, Value),
    /// Something of the design may be another by now.
    Changed,
    Asked(CanvasAsk),
    /// A comment was made: its note opens.
    Comment(Uuid),
    /// Tell when all that was changed until now is saved.
    Settle(oneshot::Sender<()>),
    /// Nobody looks at it.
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
            canvas: canvas.clone(),
            artifact,
            page: None,
            known: None,
            base: None,
            loading: None,
            loads: 0,
            tries: 0,
            is_behind: false,
            unsaved: None,
            comments: Value::Null,
            is_working: None,
            settling: Vec::new(),
        };
        tokio::spawn(hand.goes(hears));
        canvas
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
        let _ = tokio::time::timeout(SETTLES_WITHIN, is_done).await;
    }

    fn is(&self, other: &Self) -> bool {
        self.heard.same_channel(&other.heard)
    }
}

/// Changes that aren't saved yet.
struct Unsaved {
    drawn: Drawn,
    steps: i64,
    /// The `design.json` that they were made on.
    base: Option<Vec<u8>>,
    shown: Option<Shows>,
}

impl Unsaved {
    /// Two changes, one after the other, as one.
    fn then(self, next: Self) -> Self {
        let mut files = self.drawn.files;
        files.extend(next.drawn.files);
        Self {
            drawn: Drawn {
                design: next.drawn.design,
                files,
            },
            steps: self.steps + next.steps,
            base: self.base,
            shown: self.shown,
        }
    }
}

/// What it is given now.
struct Loading {
    number: u64,
    shows: Shows,
    design: Vec<u8>,
}

struct Hand {
    core: Weak<Core>,
    canvas: Canvas,
    artifact: Uuid,
    /// `None`: its page isn't there yet.
    page: Option<PageId>,
    /// The stored version it shows, with what was changed on it and saved, and
    /// its `design.json`.
    known: Option<Shows>,
    base: Option<Vec<u8>>,
    loading: Option<Loading>,
    loads: u64,
    tries: u32,
    /// The person was in the middle of something: it says when they are done.
    is_behind: bool,
    /// What couldn't be saved. It goes with the next.
    unsaved: Option<Unsaved>,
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
            let heard = match &mut news {
                None => hears.recv().await,
                Some(turns) => tokio::select! {
                    heard = hears.recv() => heard,
                    () = turn_ends(turns) => Some(Heard::Changed),
                },
            };
            let Some(core) = self.core.upgrade() else {
                return;
            };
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
                Some(Heard::Left) => {
                    self.call(&core, "aereCanvas.flush()".to_owned()).await;
                }
            }
            news = match (self.is_working, news) {
                (Some(true), None) => Some(core.subscribe()),
                (Some(true), news) => news,
                _ => None,
            };
        }
    }

    async fn ends(&mut self, core: &Arc<Core>) {
        self.save(core).await;
        self.settling.clear();
        {
            let mut open = crate::lock(&core.shelf.canvases);
            if (open.get(&self.artifact)).is_some_and(|open| open.is(&self.canvas)) {
                open.remove(&self.artifact);
            }
        }
        // What they change next is a new version.
        let id = self.artifact;
        let ended = core.on_shelf(move |all| {
            all.end_sitting(id);
            Ok(())
        });
        if let Err(why) = ended.await {
            tracing::debug!(%why, "a design's sitting goes on");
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
        if what.contains_key("escape") {
            said.push(CanvasSaid::Escape);
        }
        if let Some(ask) = what.get("ask") {
            said.push(CanvasSaid::Ask {
                part: part(ask),
                text: words(&ask["text"]),
            });
        }
        if what.contains_key("askDials") {
            said.push(CanvasSaid::Ask {
                part: None,
                text: Some(format!(
                    "Add dials to {handle}, for what I would want to try in it."
                )),
            });
        }
        if let Some(fix) = what.get("fix")
            && let Some(problem) = words(&fix["problem"])
        {
            let frame =
                json!({ "name": fix["name"], "frameName": fix["name"], "file": fix["file"] });
            let problem = aere_artifacts::title_line(&problem);
            said.push(CanvasSaid::Ask {
                part: part(&frame),
                text: Some(format!("Fix this frame: {problem}.")),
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
        if is_ready != &Value::Bool(true) {
            return;
        }
        self.page = Some(page);
        self.known = *crate::lock(&self.canvas.given);
        self.base = design.and_then(Value::as_str).map(|text| text.into());
        (self.loading, self.is_behind, self.tries) = (None, false, 0);
        crate::lock(&core.shelf.canvases).insert(self.artifact, self.canvas.clone());
        (self.comments, self.is_working) = (Value::Null, None);
        let id = self.artifact;
        let colours = core.on_shelf(move |all| match all.look(id)? {
            Look::Here(artifact) => all.house_colours(artifact.place),
            Look::Gone => Ok(Vec::new()),
        });
        let state = json!({
            "canEdit": true,
            "isStill": false,
            "isTheirs": true,
            "colours": colours.await.unwrap_or_default(),
        });
        self.call(core, format!("aereCanvas.load({})", js(&state)))
            .await;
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
        self.unsaved = Some(match self.unsaved.take() {
            Some(before) => before.then(next),
            None => next,
        });
        self.save(core).await;
    }

    async fn save(&mut self, core: &Arc<Core>) {
        let Some(unsaved) = self.unsaved.take() else {
            return;
        };
        let id = self.artifact;
        let saved = core.on_shelf(move |all| {
            let Unsaved {
                drawn,
                steps,
                base,
                shown,
            } = &unsaved;
            match all.draw(id, drawn, *steps, base.as_deref(), *shown, now_ms()) {
                Ok(drew) => Ok(Ok(drew)),
                Err(why) => Ok(Err((why, unsaved))),
            }
        });
        match saved.await {
            Ok(Ok(drew)) => {
                if drew.is_alone {
                    self.known = Some(drew.shows);
                }
                if let Ok(project) = core.project_of_place(drew.saved.artifact().place) {
                    // (It hears of that itself, and shows what others did.)
                    core.artifact_changed(&project.id, id);
                }
            }
            Ok(Err((why, unsaved))) => {
                self.unsaved = Some(unsaved);
                let text = crate::project_artifacts::for_person(why).message;
                self.tell(core, CanvasSaid::Problem { text });
            }
            Err(why) => {
                let text = crate::project_artifacts::for_person(why).message;
                self.tell(core, CanvasSaid::Problem { text });
            }
        }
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
                let state = shown.map(|shown| all.canvas_state(&shown)).transpose()?;
                let design = all.file(id, artifact.latest, DESIGN_FILE)?;
                state.flatten().zip(design)
            };
            Ok(Some((shows, is_working, state)))
        });
        let (shows, is_working, state) = match now.await {
            Ok(Some(now)) => now,
            Ok(None) => return,
            Err(why) => return tracing::warn!(%why, "a design's canvas shows what was before"),
        };
        if self.is_working != Some(is_working) {
            self.is_working = Some(is_working);
            let call = format!("aereCanvas.load({{ isWorking: {is_working} }})");
            self.call(core, call).await;
        }
        self.tell_comments(core).await;
        let Some((state, design)) = state else {
            return;
        };
        if self.loading.is_some() || self.is_behind || self.unsaved.is_some() {
            return;
        }
        self.loads += 1;
        let number = self.loads;
        self.loading = Some(Loading {
            number,
            shows,
            design,
        });
        let state = json!({ "files": state["files"], "design": state["design"] });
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
                self.canvas.changed();
            }
        }
    }

    /// Whether it took what it was given.
    async fn loaded(&mut self, core: &Arc<Core>, number: u64, is_shown: bool) {
        let Some(loading) = self.loading.take_if(|loading| loading.number == number) else {
            return;
        };
        self.tries = 0;
        if is_shown {
            self.known = Some(loading.shows);
            self.base = Some(loading.design);
            // (Something else may have come meanwhile.)
            self.canvas.changed();
        } else {
            self.is_behind = true;
        }
        let _ = core;
    }

    async fn tell_comments(&mut self, core: &Arc<Core>) {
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
        let call = match ask {
            CanvasAsk::DropPick => "aereCanvas.dropPick()",
            CanvasAsk::Zoom { by: 0 } => "aereCanvas.fit()",
            CanvasAsk::Zoom { by } if by > 0 => "aereCanvas.zoom(1.25)",
            CanvasAsk::Zoom { .. } => "aereCanvas.zoom(0.8)",
            // (The one it has takes the tool away again.)
            CanvasAsk::Tool { is_comment: true } => "aereCanvas.tool('comment')",
            CanvasAsk::Tool { is_comment: false } => "aereCanvas.tool('select')",
            CanvasAsk::Play => return self.settle_and_play(core, None).await,
        };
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
        if self.call(core, call).await.is_none() {
            self.settling.clear();
        }
    }

    /// `frame`: its id. `None`: the one that is picked.
    async fn settle_and_play(&mut self, core: &Arc<Core>, frame: Option<&str>) {
        let frame = match frame {
            Some(frame) => js(&frame.into()),
            None => "((pick) => pick && ['frame', 'thing'].includes(pick.kind) ? pick.id : '')\
                     (aereCanvas.view().pick)"
                .to_owned(),
        };
        let call = told("aereCanvas.flush()", &format!("{{ playing: {frame} }}"));
        self.call(core, call).await;
    }

    /// One that isn't there: the first.
    async fn play(&mut self, core: &Arc<Core>, frame: &str) {
        let id = self.artifact;
        let design = core.on_shelf(move |all| {
            let latest = all.shows(id)?.0;
            all.file(id, latest, DESIGN_FILE)
        });
        let design = design.await.ok().flatten().unwrap_or_default();
        let frames = Design::read(&design).frames;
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

/// Waits until some chat's turn ended.
async fn turn_ends(news: &mut broadcast::Receiver<BusMsg>) {
    loop {
        match news.recv().await {
            Ok(BusMsg::Event(event)) => {
                if let Event::TurnUpdated { turn } = &event.event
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
