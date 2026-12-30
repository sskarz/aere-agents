// Changed for Aere Agents: new here.
//! A design in the artifact viewer: its canvas, where the person changes it, and Play, where one of its frames is the page it is and its links
//! lead to the others. The canvas is the engine's page (`loft-core/src/design_canvas.rs`) and saves by itself. Here is what it can't do from
//! there: what is picked goes along with the next message, comments and questions go to the chat, a frame is played.
//!
//! A document is typed in the same way, on a page of its own (`doc.js` there): it saves by itself, and words that are picked in it go along with
//! the next message. It has no tools, no Play, and the comments of every other artifact.
//!
//! Names and words that it says are an agent's: shown as text on a line.

use super::artifact::{ArtifactView, WIDTHS, acts};
use crate::buttons::{self, Tip as _};
use crate::command_text::words_on_a_line;
use crate::press::ClaimsPress as _;
use crate::reader::Says as _;
use crate::store::{AppStore, request_in};
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::component::menu::PopupMenuItem;
use gpui_kit::component::{Icon, Sizable as _, h_flex};
use gpui_kit::{
    AnyElement, App, Context, Entity, EventEmitter, InteractiveElement as _, IntoElement as _,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, WeakEntity,
    Window, div, px,
};
use loft_protocol::{
    ArtifactComment, ArtifactCommentId, ArtifactId, ArtifactInfo, ArtifactKind, CanvasAsk,
    CanvasSaid, DesignPart, Request, Response, ThreadId,
};

const NAME_CHARACTERS: usize = 80;

/// What the person does on a design.
#[derive(Default)]
pub(super) struct Hand {
    /// The page of the frame that is played.
    pub playing: Option<String>,
    /// What is picked on the canvas.
    part: Option<DesignPart>,
    /// The next press on the canvas is where a comment goes.
    pub has_comment_tool: bool,
}

/// What a design needs of the window that it stands in.
pub(crate) enum DesignEvent {
    /// Escape was pressed, and the canvas had no use for it.
    Escaped,
    /// The person wants to write to the chat about what is picked.
    Writes,
}

impl EventEmitter<DesignEvent> for ArtifactView {}

impl ArtifactView {
    pub(super) fn is_design(&self) -> bool {
        self.kind() == Some(ArtifactKind::Design)
    }

    /// The person changes it right where it is shown: a design, or a document they type in.
    pub(super) fn is_typed_in(&self) -> bool {
        self.is_design() || self.kind() == Some(ArtifactKind::Doc)
    }

    /// What is picked goes with the next message to the chat beside it.
    pub(crate) fn part(&self) -> Option<&DesignPart> {
        self.hand.part.as_ref().filter(|_| self.is_live())
    }

    /// The person took it out of the message.
    pub(crate) fn drop_part(&mut self, cx: &mut Context<Self>) {
        self.hand.part = None;
        self.asks_canvas(CanvasAsk::DropPick, cx);
        cx.notify();
    }

    /// The page of the frame that a picture is of. `None`: the first.
    pub(super) fn frame(&self) -> Option<String> {
        let playing = self.hand.playing.clone();
        playing.or_else(|| self.part()?.file.clone())
    }

    pub(super) fn frame_name(&self) -> Option<String> {
        let name = words_on_a_line(self.part()?.frame.as_ref()?, NAME_CHARACTERS);
        (!name.is_empty()).then_some(name)
    }

    /// Another page stands there, or none.
    pub(super) fn leaves_canvas(&mut self) {
        self.hand.part = None;
        self.hand.has_comment_tool = false;
    }

    fn asks_canvas(&mut self, ask: CanvasAsk, cx: &mut Context<Self>) {
        let id = self.page().and_then(|page| page.read(cx).id().cloned());
        let Some(id) = id.filter(|_| self.is_live()) else {
            return;
        };
        let store = self.store.clone();
        let request = Request::ArtifactCanvas { id, ask };
        // (A canvas that said nothing yet isn't there yet.)
        request_in(&store, request, cx, |_, _, _| {});
    }

    /// The canvas may have been open before, with something picked or its comment tool in hand.
    pub(super) fn finds_out(&mut self, cx: &mut Context<Self>) {
        let Some(page) = self.page().filter(|_| self.is_live()).cloned() else {
            return;
        };
        let Some(id) = page.read(cx).id().cloned() else {
            return;
        };
        let store = self.store.clone();
        let ask = CanvasAsk::Say;
        let request = Request::ArtifactCanvas { id, ask };
        request_in(&store, request, cx, move |this, answer, cx| {
            let Ok(Response::CanvasSaid { said }) = answer else {
                return;
            };
            if this.is_live() && this.page() == Some(&page) {
                for said in said {
                    this.hears(said, cx);
                }
            }
        });
    }

    pub(super) fn takes_comment_tool(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let is_comment = !self.hand.has_comment_tool;
        self.asks_canvas(CanvasAsk::Tool { is_comment }, cx);
        if let Some(page) = self.page() {
            window.focus(&gpui_kit::Focusable::focus_handle(page.read(cx), cx), cx);
        }
    }

    pub(super) fn hears(&mut self, said: CanvasSaid, cx: &mut Context<Self>) {
        match said {
            CanvasSaid::Picked { part } => self.hand.part = part,
            CanvasSaid::Tool { is_comment } => self.hand.has_comment_tool = is_comment,
            CanvasSaid::Escape => cx.emit(DesignEvent::Escaped),
            CanvasSaid::Play { file, width } => self.plays(file, width, cx),
            CanvasSaid::Plays { file } => {
                if self.hand.playing.is_some() {
                    self.hand.playing = Some(file);
                }
            }
            CanvasSaid::Ask {
                part,
                text: Some(text),
            } => self.asks_chat(text, part, cx),
            CanvasSaid::Ask { part, text: None } => {
                self.hand.part = part;
                cx.emit(DesignEvent::Writes);
            }
            CanvasSaid::Comment { anchor, text } => self.comments_on(anchor, text, cx),
            CanvasSaid::ResolveComment { id } => {
                let request = Request::RemoveArtifactComments {
                    artifact_id: self.id.clone(),
                    comment_ids: vec![id],
                };
                self.change(request, cx, |_, _, _| {});
            }
            CanvasSaid::SendComment { id } => self.sends_comment(id, cx),
            CanvasSaid::Problem { text } => self.fails(text, cx),
        }
        cx.notify();
    }

    /// The chat that made it.
    pub(crate) fn made_in(&self) -> Option<(ThreadId, ArtifactId)> {
        let artifact = self.artifact.as_ref()?;
        Some((artifact.thread_id.clone(), artifact.id.clone()))
    }

    /// The chat that the design stands beside, if it may use it. `None`: the one that made it.
    fn chat_beside(&self, cx: &App) -> Option<ThreadId> {
        let artifact = self.artifact.as_ref()?;
        let store = self.store.read(cx);
        let beside = store.selected.as_ref().filter(|_| !store.has_page())?;
        let is_its = store.workspace.thread(beside)?.project_id == artifact.project_id;
        let may = *beside == artifact.thread_id || is_in_project(&self.store, artifact, cx);
        (is_its && may).then(|| beside.clone())
    }

    /// The person's words, sent from the design to its chat.
    fn asks_chat(&mut self, text: String, part: Option<DesignPart>, cx: &mut Context<Self>) {
        let request = Request::AskAboutArtifact {
            artifact_id: self.id.clone(),
            text: with_part(text, part.as_ref()),
            to: self.chat_beside(cx),
        };
        let store = self.store.clone();
        request_in(&store, request, cx, |this, answer, cx| {
            if let Err(err) = answer {
                this.fails(err.message, cx);
            }
        });
    }

    /// A comment on a design goes at once, and its answer comes back to it.
    fn comments_on(&mut self, anchor: serde_json::Value, text: String, cx: &mut Context<Self>) {
        let Some(version) = self.version() else {
            return;
        };
        let had: Vec<_> = self.comments.all.iter().map(|had| had.id.clone()).collect();
        let request = Request::AddArtifactComment {
            artifact_id: self.id.clone(),
            version,
            anchor,
            body: text.clone(),
        };
        self.change(request, cx, move |this, answer, cx| {
            let Response::Artifact { comments, .. } = answer else {
                return;
            };
            // (Several may come at once.)
            let is_new = |new: &&ArtifactComment| !had.contains(&new.id) && new.body == text;
            let new = comments.iter().rfind(is_new);
            if let Some(new) = new {
                this.sends_comment(new.id.clone(), cx);
            }
        });
    }

    fn sends_comment(&mut self, id: ArtifactCommentId, cx: &mut Context<Self>) {
        let request = Request::SendArtifactComments {
            artifact_id: self.id.clone(),
            comment_ids: vec![id],
            to: self.chat_beside(cx),
        };
        self.change(request, cx, |_, _, _| {});
    }

    // -- Play ---------------------------------------------------------------------

    pub(super) fn play_button(&self, cx: &mut Context<Self>) -> Button {
        let is_playing = self.hand.playing.is_some();
        let (icon, words) = match is_playing {
            false => (IconName::Play, "Play"),
            true => (IconName::Frame, "Back to the design"),
        };
        let button = buttons::glyph("artifact-play");
        #[cfg(all(test, feature = "test-support"))]
        let button = button.debug_selector(|| "play".into());
        (button.icon(icon).tip(words)).on_click(cx.listener(|this, _, _, cx| this.play_pressed(cx)))
    }

    fn play_pressed(&mut self, cx: &mut Context<Self>) {
        if self.hand.playing.is_some() {
            self.stops_playing(cx);
            return;
        }
        // What was changed a moment ago is saved first, and it is the frame that is picked.
        if self.is_live() {
            return self.asks_canvas(CanvasAsk::Play, cx);
        }
        let Some(version) = self.version() else {
            return;
        };
        let request = Request::DesignFrames {
            artifact_id: self.id.clone(),
            version,
        };
        let store = self.store.clone();
        request_in(&store, request, cx, move |this, answer, cx| match answer {
            Ok(Response::DesignFrames { frames }) => {
                if this.version() != Some(version) || this.is_live() {
                    return;
                }
                match frames.into_iter().next() {
                    Some(first) => this.plays(first.file, first.width, cx),
                    None => this.says(super::build::NO_FRAMES.into(), cx),
                }
            }
            Ok(_) => {}
            Err(err) => this.fails(err.message, cx),
        });
    }

    /// The frame is laid out as the narrowest of the widths that has room for it.
    fn plays(&mut self, file: String, width: u32, cx: &mut Context<Self>) {
        if self.hand.playing.is_some() {
            return;
        }
        self.leaves_canvas();
        self.hand.playing = Some(file);
        let fits = WIDTHS.iter().rev().find(|(_, there)| width <= *there);
        self.set_width(fits.map(|(_, width)| *width), cx);
    }

    /// Whether something was played.
    pub(crate) fn stops_playing(&mut self, cx: &mut Context<Self>) -> bool {
        let was_playing = self.hand.playing.take().is_some();
        if was_playing {
            // (The page that is played stays as it is until the canvas is there.)
            self.width = None;
            cx.notify();
        }
        was_playing
    }

    pub(super) fn asks_to_build(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(version), Some(artifact)) = (self.version(), self.artifact.clone()) else {
            return;
        };
        let picked = self.part().and_then(|part| part.file.clone());
        super::build::ask(&self.store, artifact, version, picked, window, cx);
    }
}

/// An agent reads what the person means after their words.
pub(crate) fn with_part(text: String, part: Option<&DesignPart>) -> String {
    match part {
        Some(part) if text.is_empty() => part.line.clone(),
        // (A message that was taken back has it already.)
        Some(part) if text.ends_with(&part.line) => text,
        Some(part) => format!("{text}\n\n{}", part.line),
        None => text,
    }
}

/// What is picked, in the message box.
pub(crate) fn chip(view: Entity<ArtifactView>, part: &DesignPart, p: &Palette) -> AnyElement {
    let name = SharedString::from(words_on_a_line(&part.name, NAME_CHARACTERS));
    // (Words of a document are in no frame.)
    let icon = match part.frame.is_none() && part.file.is_some() {
        true => IconName::FileText,
        false => IconName::Frame,
    };
    let row = h_flex().id("picked-part");
    let drop = div().id("drop-part");
    #[cfg(all(test, feature = "test-support"))]
    let (row, drop) = (
        row.debug_selector(|| "picked part".into()),
        drop.debug_selector(|| "drop part".into()),
    );
    row.gap_1p5()
        .items_center()
        .max_w(px(300.))
        .px_1p5()
        .py(px(3.))
        .rounded(px(8.))
        .border_1()
        .border_color(p.accent.opacity(0.35))
        .bg(p.accent.opacity(0.08))
        .text_xs()
        .holds(name.clone())
        .child(Icon::new(icon).xsmall().text_color(p.accent))
        .child(div().min_w_0().truncate().child(name.clone()))
        .child(
            drop.flex_none()
                .cursor_pointer()
                .p(px(2.))
                .rounded(px(5.))
                .text_color(p.muted_foreground)
                .hover(|d| d.bg(p.selected).text_color(p.foreground))
                .says(format!("Leave out {name}"))
                .child(Icon::new(IconName::X).xsmall())
                .claims_press()
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    view.update(cx, |view, cx| view.drop_part(cx));
                }),
        )
        .into_any_element()
}

/// "Use as House Style", in the menu of a project's design.
pub(super) fn style(
    store: &Entity<AppStore>,
    view: &WeakEntity<ArtifactView>,
    of: &ArtifactInfo,
    cx: &App,
) -> Option<PopupMenuItem> {
    if of.kind != ArtifactKind::Design || !is_in_project(store, of, cx) {
        return None;
    }
    let is_it = of.is_house_style;
    let words = match is_it {
        true => "Stop Using as House Style",
        false => "Use as House Style",
    };
    let item = acts(view, words, move |view, _, cx| {
        let request = Request::SetHouseStyle {
            artifact_id: view.id.clone(),
            is_it: !is_it,
        };
        view.change(request, cx, |_, _, _| {});
    });
    Some(item.icon(IconName::Palette))
}

/// It isn't of a chat outside projects.
pub(super) fn is_in_project(store: &Entity<AppStore>, of: &ArtifactInfo, cx: &App) -> bool {
    let store = store.read(cx);
    let mut projects = store.workspace.projects.iter();
    let project = projects.find(|project| project.id == of.project_id);
    project.is_some_and(|project| !store.is_chats(project))
}
