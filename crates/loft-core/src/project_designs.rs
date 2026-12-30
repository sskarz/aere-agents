// Added for Aere Agents.
//! What only designs have (`aere-artifacts/src/design.rs`): pictures of their
//! frames, for the agent that looks its work over and for the person's files;
//! comments with an answer; the project's house style; and handing one to a
//! coding thread. Slides are a design too, but no style and nothing to build:
//! they are saved for PowerPoint. The canvas is `design_canvas.rs`.

use crate::pages::{ArtifactHost, BOARD, Drawing, PAGE_WIDE, SheetAs};
use crate::project_artifacts::{for_person, picture, uuid};
use crate::project_tools::{Done, nonce};
use crate::thread::Outgoing;
use crate::{BusMsg, Core, CoreResult, Way, internal, lock};
use aere_artifacts::{
    Artifact, Artifacts, DESIGN_FILE, Design, Kind, Maker, Payload, Place, Problem, Shown, Slide,
    Words,
};
use aere_tools::answer::artifacts as words;
use aere_tools::{ArtifactId as Named, Refusal};
use loft_protocol::{
    ArtifactFormat, ArtifactId, CanvasAsk, CanvasSaid, DesignFrame, ErrorBody, ErrorCode, Event,
    HarnessId, ItemBody, PageId, ProjectId, Response, Thread, ThreadId, ThreadStatus, TurnId,
    TurnStatus,
};
use loft_store::now_ms;
use std::collections::{BTreeMap, HashSet};
use std::pin::Pin;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use tokio::sync::broadcast;
use uuid::Uuid;

/// What went wrong in a page while it was drawn, at most.
const WRONGS: usize = 20;
/// How long its page may take to load.
const LOADS_WITHIN: Duration = Duration::from_secs(if cfg!(test) { 60 } else { 15 });
/// What all frames of one design may take as files, and how long that may.
const EXPORTED: usize = 256 * 1_024 * 1_024;
const EXPORTS_WITHIN: Duration = Duration::from_secs(5 * 60);
const TOO_MUCH: &str = "All of it together is too large.";
/// How long a message may be neither in line nor said, on its way between.
const BETWEEN: Duration = Duration::from_secs(1);
const NO_FRAMES: &str = "The design has no frames yet.";
const NO_SLIDES: &str = "There are no slides yet.";
/// The first words of a thread that builds one, as a title.
const TITLE: usize = 80;

/// The page of an artifact that is drawn, and what goes wrong in it.
struct Drawn {
    page: Arc<dyn ArtifactHost>,
    wrongs: Arc<Mutex<Vec<String>>>,
}

impl ArtifactHost for Drawn {
    fn answer(
        &self,
        method: String,
        address: String,
    ) -> Pin<Box<dyn Future<Output = aere_artifacts::Answer> + Send>> {
        self.page.answer(method, address)
    }

    fn went_wrong(&self, problem: String) {
        let mut wrongs = lock(&self.wrongs);
        if wrongs.len() < WRONGS && !wrongs.contains(&problem) {
            wrongs.push(problem);
        }
    }
}

/// A version as an agent or the person has it drawn.
struct Sheet {
    artifact: Artifact,
    version: u32,
    /// The page of a design's frame.
    file: Option<String>,
    width: u32,
    height: Option<u32>,
}

impl Sheet {
    fn of_frame(artifact: &Artifact, version: u32, frame: &aere_artifacts::Frame) -> Self {
        Self {
            artifact: artifact.clone(),
            version,
            file: Some(frame.file.clone()),
            width: frame.width as u32,
            height: frame.height.map(|height| height as u32),
        }
    }
}

fn no_frames(of: &Artifact) -> ErrorBody {
    let why = match of.kind {
        Kind::Slides => NO_SLIDES,
        _ => NO_FRAMES,
    };
    ErrorBody::new(ErrorCode::Conflict, why)
}

fn too_much(why: &str) -> ErrorBody {
    ErrorBody::new(ErrorCode::Conflict, why)
}

fn no_answer(name: &str) -> String {
    format!("{name} stopped before it answered.")
}

impl Core {
    /// The canvas of a design that somebody has open.
    pub(crate) fn canvas_of(&self, artifact: Uuid) -> Option<crate::design_canvas::Canvas> {
        lock(&self.shelf.canvases).get(&artifact).cloned()
    }

    /// What the person changed on its canvas a moment ago is saved then.
    pub(crate) async fn settles_canvas(&self, artifact: Uuid) {
        if let Some(canvas) = self.canvas_of(artifact) {
            canvas.settles().await;
        }
    }

    /// The same of all of them, before the browser stops.
    pub(crate) async fn settles_canvases(&self) {
        let open: Vec<_> = lock(&self.shelf.canvases).values().cloned().collect();
        let mut settling = tokio::task::JoinSet::new();
        for canvas in open {
            settling.spawn(async move { canvas.settles().await });
        }
        while settling.join_next().await.is_some() {}
    }

    /// When the turn began that `chat`'s agent is at.
    pub(crate) fn busy_turn(&self, chat: &ThreadId) -> Option<i64> {
        let last = self.with_store(|s| s.last_turn(chat)).ok()??;
        (last.status == TurnStatus::Running).then_some(last.started_at_ms)
    }

    // MARK: Pictures

    async fn draw_sheet(
        self: &Arc<Self>,
        sheet: &Sheet,
        to: SheetAs,
    ) -> CoreResult<(Vec<u8>, Vec<String>)> {
        let its = (Some(sheet.version), sheet.file.as_deref());
        let (mut request, profile, program) = self.showing(&sheet.artifact, its).await?;
        let wrongs = Arc::new(Mutex::new(Vec::new()));
        request.host = Arc::new(Drawn {
            page: request.host.clone(),
            wrongs: wrongs.clone(),
        });
        let what = Drawing::Sheet {
            width: sheet.width,
            height: sheet.height,
            to,
        };
        let bus = self.bus.clone();
        let (drawn, seen) = self
            .pages
            .draw_artifact(
                request,
                what,
                LOADS_WITHIN,
                program.as_deref(),
                &profile,
                bus,
            )
            .await?;
        let mut wrongs = std::mem::take(&mut *lock(&wrongs));
        wrongs.extend(seen);
        Ok((drawn, wrongs))
    }

    /// An agent looks at its work: `file` of a design, all of it, or a page,
    /// drawn, with what is plainly wrong.
    pub(crate) async fn look_for_agent(
        self: &Arc<Self>,
        by: Maker,
        name: Named,
        file: Option<String>,
        version: Option<u32>,
    ) -> Done {
        struct Found {
            sheet: Sheet,
            told: words::Version,
            design: Option<(Vec<String>, Vec<String>)>,
            loose: Vec<String>,
        }
        let found = self.on_shelf(move |all| {
            let it = all.named(&name.to_string(), &by)?;
            let version = version.unwrap_or(it.latest);
            let told = crate::project_artifacts::as_told(&it, version, None);
            if !it.kind.is_design() {
                // (That it is there.)
                all.payload(it.id, version)?;
                return Ok(Found {
                    sheet: Sheet {
                        artifact: it,
                        version,
                        file: None,
                        width: PAGE_WIDE,
                        height: None,
                    },
                    told,
                    design: None,
                    loose: Vec::new(),
                });
            }
            let payload = all.payload(it.id, version)?;
            let files = payload.files();
            let design = Design::read(files.get(DESIGN_FILE).map_or(&[], Vec::as_slice));
            let file = file.filter(|file| !file.is_empty() && file != DESIGN_FILE);
            if let Some(file) = &file
                && !files.contains_key(file)
            {
                let words = format!("{name} v{version} has no page {file}.");
                return Err(Problem::Refused(words));
            }
            let pages = |is_there: Option<bool>| {
                let frames = design.frames.iter().map(|frame| frame.file.clone());
                let its =
                    frames.filter(|file| is_there.is_none_or(|is| files.contains_key(file) == is));
                its.collect::<Vec<_>>()
            };
            let frame = design
                .frames
                .iter()
                .find(|one| Some(&one.file) == file.as_ref());
            let sheet = match (&file, frame) {
                (Some(_), Some(frame)) => Sheet::of_frame(&it, version, frame),
                (Some(_), None) => Sheet {
                    artifact: it.clone(),
                    version,
                    file: file.clone(),
                    width: PAGE_WIDE,
                    height: None,
                },
                (None, _) => Sheet {
                    artifact: it.clone(),
                    version,
                    file: None,
                    width: BOARD.0,
                    height: Some(BOARD.1),
                },
            };
            Ok(Found {
                sheet,
                told,
                design: file.is_none().then(|| (pages(None), pages(Some(false)))),
                loose: file.map_or_else(Vec::new, |file| aere_artifacts::loose_ends(files, &file)),
            })
        });
        let refused = |why: Problem| Refusal(why.words().to_owned());
        let found = found.await.map_err(refused)?;
        // (The browser is the person's too. Never closed.)
        let one_of_few = self.shelf.looking.acquire().await;
        let drawn = self.draw_sheet(&found.sheet, SheetAs::Seen).await;
        drop(one_of_few);
        let (png, mut wrong) = drawn.map_err(|err| {
            let why = words::Problem::NotDrawn {
                artifact: name,
                why: err.message,
            };
            Refusal::from(why)
        })?;
        wrong.extend(found.loose);
        let small = self.on_picture(move || picture(&png)).await;
        let (frames, missing) = found.design.clone().unwrap_or_default();
        Ok(words::looks(
            words::Looks {
                version: found.told,
                file: found.sheet.file,
                picture: small.map_err(refused)?,
                wrong: found.design.is_none().then_some(wrong),
                frames,
                missing,
            },
            nonce(),
        ))
    }

    /// A design's version, its frames that have a page, and its files.
    async fn frames_of(
        &self,
        id: Uuid,
        version: u32,
    ) -> CoreResult<(Payload, Vec<aere_artifacts::Frame>)> {
        let read = self.on_shelf(move |all| {
            let payload = all.payload(id, version)?;
            let design = payload.files().get(DESIGN_FILE);
            let mut frames = Design::read(design.map_or(&[], Vec::as_slice)).frames;
            frames.retain(|frame| payload.files().contains_key(&frame.file));
            Ok((payload, frames))
        });
        read.await.map_err(for_person)
    }

    /// A PNG of the frame whose page is `file`, or else of the first.
    pub(crate) async fn frame_picture(
        self: &Arc<Self>,
        artifact: &Artifact,
        version: u32,
        file: Option<&str>,
    ) -> CoreResult<Vec<u8>> {
        let (_, frames) = self.frames_of(artifact.id, version).await?;
        let its = frames.iter().find(|one| Some(&*one.file) == file);
        let frame = its.or(frames.first()).ok_or_else(|| no_frames(artifact))?;
        let sheet = Sheet::of_frame(artifact, version, frame);
        Ok(self.draw_sheet(&sheet, SheetAs::Png).await?.0)
    }

    /// What is drawn for the person's file of a design. `None`: that format
    /// is its files themselves.
    pub(crate) async fn design_as(
        self: &Arc<Self>,
        artifact: &Artifact,
        version: u32,
        format: ArtifactFormat,
        file: Option<&str>,
    ) -> CoreResult<Option<DesignFile>> {
        let drawn = self.design_drawn(artifact, version, format, file);
        let drawn = tokio::time::timeout(EXPORTS_WITHIN, drawn).await;
        drawn.unwrap_or_else(|_| Err(too_much("It took too long.")))
    }

    async fn design_drawn(
        self: &Arc<Self>,
        artifact: &Artifact,
        version: u32,
        format: ArtifactFormat,
        file: Option<&str>,
    ) -> CoreResult<Option<DesignFile>> {
        match format {
            ArtifactFormat::Png => {
                let png = self.frame_picture(artifact, version, file).await?;
                return Ok(Some(DesignFile::One(png)));
            }
            ArtifactFormat::PowerPoint => {
                let file = self.power_point(artifact, version).await?;
                return Ok(Some(DesignFile::One(file)));
            }
            ArtifactFormat::Frames | ArtifactFormat::Pdf => {}
            _ => return Ok(None),
        }
        let (_, frames) = self.frames_of(artifact.id, version).await?;
        let (mut pictures, mut sheets) = (BTreeMap::new(), Vec::new());
        let mut names = HashSet::new();
        let mut bytes = 0;
        for frame in &frames {
            let sheet = Sheet::of_frame(artifact, version, frame);
            let to = match format {
                ArtifactFormat::Pdf => SheetAs::Pdf,
                _ => SheetAs::Png,
            };
            let drawn = self.draw_sheet(&sheet, to).await?.0;
            bytes += drawn.len();
            if bytes > EXPORTED {
                return Err(too_much(TOO_MUCH));
            }
            if format == ArtifactFormat::Pdf {
                sheets.push(drawn);
                continue;
            }
            let name = aere_artifacts::folder_name(&frame.name);
            let free = |number: u32| match number {
                1 => format!("{name}.png"),
                _ => format!("{name} {number}.png"),
            };
            // (Most disks take a large letter and a small one for the same.)
            let name = (1..)
                .map(free)
                .find(|name| names.insert(name.to_lowercase()));
            pictures.insert(name.unwrap_or_default(), drawn);
        }
        if frames.is_empty() {
            return Err(no_frames(artifact));
        }
        if format == ArtifactFormat::Pdf {
            let whole = tokio::task::spawn_blocking(move || crate::pages::pdf::joined(&sheets));
            let whole = whole.await.map_err(internal)?;
            let whole = whole.ok_or_else(|| internal("Aere couldn’t put its pages together."))?;
            return Ok(Some(DesignFile::One(whole)));
        }
        Ok(Some(DesignFile::Folder(pictures)))
    }

    /// For each slide a picture of all but its words, and these as text.
    async fn power_point(
        self: &Arc<Self>,
        artifact: &Artifact,
        version: u32,
    ) -> CoreResult<Vec<u8>> {
        let (_, frames) = self.frames_of(artifact.id, version).await?;
        let (mut slides, mut bytes) = (Vec::new(), 0);
        for frame in frames {
            let sheet = Sheet::of_frame(artifact, version, &frame);
            let (mut picture, said) = self.draw_sheet(&sheet, SheetAs::Wordless).await?;
            // (What went wrong in its page comes before them.)
            let words = match Words::all(said.last().map_or("", |said| said)) {
                Ok(words) => words,
                // They can't be had as text: they stay in the picture.
                Err(_) => {
                    picture = self.draw_sheet(&sheet, SheetAs::Png).await?.0;
                    Vec::new()
                }
            };
            bytes += picture.len();
            if bytes > EXPORTED {
                return Err(too_much(TOO_MUCH));
            }
            slides.push(Slide {
                name: frame.name,
                picture,
                words,
            });
        }
        if slides.is_empty() {
            return Err(no_frames(artifact));
        }
        let title = artifact.title.clone();
        let file = move || aere_artifacts::power_point(&slides, &title, now_ms());
        let file = tokio::task::spawn_blocking(file).await;
        file.map_err(internal)?.map_err(for_person)
    }

    // MARK: The person

    pub(crate) async fn ask_canvas(&self, page: &PageId, ask: CanvasAsk) -> CoreResult<Response> {
        let shown = self.pages.artifact_shown(page)?;
        let none = || ErrorBody::new(ErrorCode::NotFound, "That page shows no canvas.");
        if shown.is_canvas() && !self.pages.is_live_artifact(page) {
            return self.ask_earlier(page, &shown, ask).await;
        }
        let canvas = self.canvas_of(shown.artifact()).ok_or_else(none)?;
        if ask == CanvasAsk::Say {
            let said = canvas.says().await;
            return Ok(Response::CanvasSaid { said });
        }
        canvas.asked(ask);
        Ok(Response::Ok)
    }

    /// The canvas that shows a version from before: nothing is changed there, but slides are shown from the one it is at.
    async fn ask_earlier(
        &self,
        page: &PageId,
        shown: &Shown,
        ask: CanvasAsk,
    ) -> CoreResult<Response> {
        let (id, version) = (shown.artifact(), shown.version());
        let design = self.on_shelf(move |all| all.file(id, version, DESIGN_FILE));
        let design = design.await.map_err(for_person)?.unwrap_or_default();
        let frames = Design::read(&design).frames;
        let calls = async |call: String| {
            let within = Duration::from_secs(5);
            self.pages.ask_canvas(page, call, within).await
        };
        match ask {
            CanvasAsk::Play => {
                let at = calls("aereCanvas.view().slide ?? ''".to_owned()).await;
                let at = frames.iter().find(|one| at == Some(one.id.as_str().into()));
                let said = at.map(|one| CanvasSaid::Play {
                    file: one.file.clone(),
                    width: one.width as u32,
                });
                Ok(Response::CanvasSaid {
                    said: said.into_iter().collect(),
                })
            }
            CanvasAsk::Slide { file } => {
                if let Some(slide) = frames.iter().find(|one| one.file == file) {
                    calls(crate::design_canvas::to_slide(&slide.id)).await;
                }
                Ok(Response::Ok)
            }
            _ => Err(ErrorBody::new(
                ErrorCode::NotFound,
                "That page shows no canvas.",
            )),
        }
    }

    pub(crate) async fn design_frames(
        &self,
        id: &ArtifactId,
        version: u32,
    ) -> CoreResult<Response> {
        let (artifact, version) = self.settled(id, version).await?;
        let design = self.on_shelf(move |all| all.file(artifact.id, version, DESIGN_FILE));
        let design = design.await.map_err(for_person)?.unwrap_or_default();
        let frames = Design::read(&design).frames.into_iter();
        let frames = frames.map(|frame| DesignFrame {
            name: frame.name,
            file: frame.file,
            width: frame.width as u32,
        });
        Ok(Response::DesignFrames {
            frames: frames.collect(),
        })
    }

    pub(crate) async fn set_house_style(
        &self,
        id: &ArtifactId,
        is_it: bool,
    ) -> CoreResult<Response> {
        let artifact = self.artifact(id).await?;
        let set = self.on_shelf(move |all| {
            let before = all.house_style(artifact.place)?;
            all.set_house_style(artifact.id, is_it)?;
            Ok(before.map(|before| before.id))
        });
        let before = set.await.map_err(for_person)?;
        let project = self.project_of_place(artifact.place)?.id;
        for changed in before.into_iter().filter(|before| *before != artifact.id) {
            self.artifact_changed(&project, changed);
        }
        self.artifact_changed(&project, artifact.id);
        self.read_artifact(id).await
    }

    /// The person's words to `chat`: now, or in line if it is at work.
    pub(crate) async fn person_says(
        self: &Arc<Self>,
        chat: &ThreadId,
        text: String,
    ) -> CoreResult<()> {
        self.person_typed(chat, "", None).await;
        let message = Outgoing::typed(text, Vec::new());
        let mut gone_out = self.send_in(chat, message.clone(), Way::Send).await;
        if matches!(&gone_out, Err(err) if err.code == ErrorCode::Conflict) {
            gone_out = self.send_in(chat, message, Way::Queue).await;
        }
        if gone_out.is_err() {
            self.person_not_heard(chat);
        }
        gone_out.map(|_| ())
    }

    pub(crate) async fn ask_about_artifact(
        self: &Arc<Self>,
        id: &ArtifactId,
        text: String,
        to: Option<&ThreadId>,
    ) -> CoreResult<Response> {
        let artifact = self.artifact(id).await?;
        if text.trim().is_empty() {
            return Err(ErrorBody::new(ErrorCode::BadRequest, "it says nothing"));
        }
        let chat = self.hears_of(&artifact, to)?;
        self.check_thread_goes_on(&chat.id)?;
        // (Its agent reads what the person changed until now.)
        self.settles_canvas(artifact.id).await;
        self.person_says(&chat.id, text).await?;
        Ok(Response::Ok)
    }

    /// Each as a message of its own, whose answer comes back to it.
    pub(crate) async fn send_design_comments(
        self: &Arc<Self>,
        artifact: &Artifact,
        comments: Vec<aere_artifacts::Comment>,
        chat: &Thread,
        label: String,
    ) -> CoreResult<()> {
        let project = self.project_of_place(artifact.place)?.id;
        let to = uuid(chat.id.as_str())?;
        let name = crate::forks::harness_display(&chat.harness).to_owned();
        for comment in comments {
            let Some(text) = aere_artifacts::design_message(artifact, &comment) else {
                continue;
            };
            let (one, label) = (comment.id, label.clone());
            // Written down first: whatever happens then, none goes out twice.
            let marked =
                self.on_shelf(move |all| all.mark_sent(&[one], &label, Some(to), true, now_ms()));
            if marked.await.map_err(for_person)?.is_empty() {
                // (Another window sent it, or it was removed meanwhile.)
                continue;
            }
            self.artifact_changed(&project, artifact.id);
            self.settles_canvas(artifact.id).await;
            let news = self.subscribe();
            if let Err(err) = self.person_says(&chat.id, text.clone()).await {
                let why = err.message.clone();
                self.comment_heard(&project, artifact.id, one, Err(why))
                    .await;
                return Err(err);
            }
            let there = self.on_shelf(move |all| all.got_there(&[one]));
            if let Err(why) = there.await {
                tracing::warn!(%why, "a comment may be sent again");
            }
            let core = Arc::downgrade(self);
            let (chat, name, project, of) =
                (chat.id.clone(), name.clone(), project.clone(), artifact.id);
            tokio::spawn(async move {
                let end = ends(core.clone(), news, &chat, &text).await;
                let Some(core) = core.upgrade() else {
                    return;
                };
                let answer = match end {
                    End::NotThere => Err(format!("{name} didn’t get it.")),
                    End::Over => core
                        .said_to(&chat, &text)
                        .map(|answer| (answer, name.clone()))
                        .ok_or_else(|| no_answer(&name)),
                };
                core.comment_heard(&project, of, one, answer).await;
            });
        }
        Ok(())
    }

    async fn comment_heard(
        &self,
        project: &ProjectId,
        artifact: Uuid,
        comment: Uuid,
        answer: Result<(String, String), String>,
    ) {
        let heard = self.on_shelf(move |all| {
            let answer = match &answer {
                Ok((answer, by)) => Ok((&**answer, &**by)),
                Err(why) => Err(Some(&**why)),
            };
            all.answer_comment(comment, answer)
        });
        match heard.await {
            Ok(true) => self.artifact_changed(project, artifact),
            Ok(false) => {}
            Err(why) => tracing::warn!(%why, "a comment has no answer"),
        }
    }

    /// The last that `chat`'s agent said to the person's `message` before they
    /// wrote again, or else the last it said after that. One that it read with
    /// a step of the turn that ended then stands below its answer.
    fn said_to(&self, chat: &ThreadId, message: &str) -> Option<String> {
        let (mut newest, mut its) = (None, None);
        let (mut is_newest, mut is_found) = (true, false);
        let look = |item: loft_protocol::Item| match item.body {
            ItemBody::UserMessage { .. } if is_found => None,
            _ if is_found => match item.body {
                ItemBody::AssistantMessage { text, .. } => Some(Some(text)),
                _ => Some(None),
            },
            ItemBody::UserMessage { text, .. } if text == message => {
                is_found = true;
                (!is_newest).then_some(None)
            }
            ItemBody::UserMessage { .. } => {
                is_newest = false;
                its = None;
                None
            }
            ItemBody::AssistantMessage { text, .. } => {
                if aere_artifacts::answer_in(&text).is_some() {
                    newest.get_or_insert_with(|| text.clone());
                    its.get_or_insert(text);
                }
                is_newest = false;
                None
            }
            _ => {
                is_newest = false;
                None
            }
        };
        let above = self.with_store(|s| s.find_item_newest_first(chat, look));
        let above = above.ok()?.flatten();
        if !is_found {
            return None;
        }
        let above = above.filter(|text| aere_artifacts::answer_in(text).is_some());
        its.or(newest).or(above)
    }

    /// The turn that `chat`'s agent answers `message` in, if that still runs.
    /// `Err`: it waits in line.
    fn answers_in(&self, chat: &ThreadId, message: &str) -> Result<Option<TurnId>, ()> {
        let (is_in_line, last) = self
            .with_store(|s| {
                let is_in_line = s.queue(chat)?.iter().any(|one| one.text == message);
                Ok((is_in_line, s.last_turn(chat)?))
            })
            .unwrap_or_default();
        if is_in_line {
            return Err(());
        }
        let runs = last.filter(|turn| turn.status == TurnStatus::Running);
        Ok(runs.map(|turn| turn.id))
    }

    /// A coding thread gets a design's frames, or the chat that made it does.
    pub(crate) async fn build_design(
        self: &Arc<Self>,
        id: &ArtifactId,
        version: u32,
        files: Vec<String>,
        into: Option<ProjectId>,
        harness: Option<HarnessId>,
    ) -> CoreResult<Response> {
        let (artifact, version) = self.settled(id, version).await?;
        if artifact.kind != Kind::Design {
            return Err(ErrorBody::new(ErrorCode::BadRequest, "that is no design"));
        }
        let design = self.on_shelf(move |all| all.file(artifact.id, version, DESIGN_FILE));
        let design = design.await.map_err(for_person)?.unwrap_or_default();
        let all = Design::read(&design).frames;
        let picked: Vec<_> = (all.iter())
            .filter(|frame| files.contains(&frame.file))
            .cloned()
            .collect();
        if picked.is_empty() {
            return Err(no_frames(&artifact));
        }
        let is_all = picked.len() == all.len();
        // (The version that is named stays as it is: what the person changes
        // next is another.)
        let ended = self.on_shelf(move |all| {
            all.end_sitting(artifact.id);
            Ok(())
        });
        ended.await.map_err(for_person)?;
        let Some(into) = into else {
            let task = aere_artifacts::build_task(&artifact, version, &picked, is_all);
            let chat = self.hears_of(&artifact, None)?;
            self.check_thread_goes_on(&chat.id)?;
            self.person_says(&chat.id, task).await?;
            return Ok(Response::Ok);
        };
        let project = self.project(&into)?;
        self.check_not_archived(&project)?;
        let place = self.place_of(&project)?;
        if place == Place::Chats {
            return Err(ErrorBody::new(ErrorCode::BadRequest, "it needs a project"));
        }
        let harness = match harness {
            Some(harness) => harness,
            None => {
                let made_by = HarnessId(artifact.agent.clone());
                self.threads_agent(&project, made_by)
            }
        };
        // (An agent reads only its own project's.)
        let (design, version) = if place == artifact.place {
            (artifact, version)
        } else {
            let copied = self.on_shelf(move |all: &mut Artifacts| {
                let payload = all.payload(artifact.id, version)?;
                let mut by = Maker::person(&artifact);
                by.place = place;
                let (title, summary) = (&artifact.title, &artifact.summary);
                all.create(Uuid::new_v4(), title, summary, &payload, &by, now_ms())
            });
            let copy = copied.await.map_err(for_person)?;
            self.artifact_changed(&project.id, copy.id);
            (copy, 1)
        };
        let task = aere_artifacts::build_task(&design, version, &picked, is_all);
        let title: String = format!("Build {}", design.title)
            .chars()
            .take(TITLE)
            .collect();
        let thread = self.create_in(ThreadId::new(), &project, harness, Some(title))?;
        self.person_says(&thread.id, task).await?;
        Ok(Response::Thread { thread })
    }
}

/// A design for the person's disk.
pub(crate) enum DesignFile {
    One(Vec<u8>),
    Folder(BTreeMap<String, Vec<u8>>),
}

enum End {
    /// The turn that had it is over.
    Over,
    /// It was taken out of the line, or its chat is gone.
    NotThere,
}

/// Waits until the turn that takes `text` in chat `id` is over.
async fn ends(
    core: Weak<Core>,
    mut news: broadcast::Receiver<BusMsg>,
    id: &ThreadId,
    text: &str,
) -> End {
    let (mut turn, mut has_failed): (Option<TurnId>, _) = (None, false);
    let (mut waits_in_line, mut left_the_line) = (false, None);
    loop {
        let next = match left_the_line {
            None => news.recv().await,
            Some(at) => match tokio::time::timeout_at(at, news.recv()).await {
                Ok(next) => next,
                Err(_) => return End::NotThere,
            },
        };
        let event = match next {
            Ok(BusMsg::Event(event)) => event,
            Ok(_) => continue,
            // Too much happened to have seen it all: what stands there counts.
            Err(broadcast::error::RecvError::Lagged(_)) => {
                match core.upgrade().map(|core| core.answers_in(id, text)) {
                    Some(Err(())) => (waits_in_line, left_the_line) = (true, None),
                    Some(Ok(Some(runs))) => (turn, left_the_line) = (Some(runs), None),
                    Some(Ok(None)) | None => return End::Over,
                }
                continue;
            }
            Err(broadcast::error::RecvError::Closed) => return End::Over,
        };
        match &event.event {
            Event::ItemUpserted { item } if item.thread_id == *id => {
                if let ItemBody::UserMessage { text: this, .. } = &item.body
                    && this == text
                {
                    turn.clone_from(&item.turn_id);
                    left_the_line = None;
                }
            }
            Event::QueueUpdated { thread_id, queue } if thread_id == id && turn.is_none() => {
                let was_there = waits_in_line;
                waits_in_line = queue.iter().any(|message| message.text == text);
                if waits_in_line {
                    left_the_line = None;
                } else if was_there {
                    left_the_line = Some(tokio::time::Instant::now() + BETWEEN);
                }
            }
            Event::TurnUpdated { turn: ended }
                if ended.status != TurnStatus::Running
                    && (turn.as_ref() == Some(&ended.id)
                        || has_failed && ended.thread_id == *id) =>
            {
                // After a limit it goes on with what it has, by itself or when
                // the person says so. Else the thread says that it failed.
                if ended.status != TurnStatus::Failed {
                    return End::Over;
                }
                has_failed = true;
            }
            Event::ThreadUpdated { thread }
                if thread.id == *id
                    && (thread.status == ThreadStatus::Archived
                        || has_failed
                            && thread.limit.is_none()
                            && (thread.status == ThreadStatus::Error || thread.is_resolved())) =>
            {
                return End::Over;
            }
            Event::ThreadDeleted { thread_id } | Event::ThreadAside { thread_id }
                if thread_id == id =>
            {
                return End::NotThere;
            }
            _ => {}
        }
    }
}
