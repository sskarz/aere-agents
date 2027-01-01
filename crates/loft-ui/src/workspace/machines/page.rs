// Changed for Aere Agents: new here.
//! What is open on another machine, in the conversation's place: a project's own chat with its threads beside it, or a chat of no project.
//! The chats themselves are drawn in `transcript.rs`.

use super::super::*;
use super::said;
use super::terminals::{Scope, Strip, TerminalsThere};
use super::*;
use crate::ask::AskForm;
use crate::ask::change::ChangeCard;
use crate::buttons::{self, Tip as _};
use crate::pictures::SafeImage;
use gpui_kit::Div;
use gpui_kit::Focusable as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use loft_protocol::{HarnessId, MachineFolder, MachineFolders};

/// The threads beside a project's own chat. In less than `NARROW` they take its place.
const PANEL: f32 = 420.;
const NARROW: f32 = 760.;
/// Folders that are offered for a new chat before "Choose Another Folder…".
const FOLDERS: usize = 6;
const THREAD_HEADING: f32 = 42.;
const THREAD_ROW: f32 = 54.;
/// Under a chat its terminals take this much at least, and at most so much of the page.
const DRAWER_LEAST: f32 = 140.;
const DRAWER_MOST: f32 = 0.75;
/// What can be taken hold of to pull them higher.
const GRIP: f32 = 8.;

/// A chat, as the person writes in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Chat {
    pub machine: String,
    /// `None`: outside projects.
    pub project: Option<String>,
    /// `None`: a project's own chat that nobody has written in, as far as is known.
    pub id: Option<String>,
    /// It begins with the first message.
    pub is_new: bool,
    /// Beside its project's own chat.
    pub is_thread: bool,
}

impl Chat {
    /// What was typed in it is kept under this.
    pub fn key(&self) -> String {
        let id = self.id.as_ref().or(self.project.as_ref());
        format!("{}/{}", self.machine, id.map_or("", String::as_str))
    }

    pub fn there(&self) -> Option<ThreadId> {
        Some(ThreadId::there(&self.machine, self.id.as_ref()?))
    }

    pub fn is_coordinator(&self) -> bool {
        self.project.is_some() && !self.is_thread
    }
}

/// The box of one chat, with what is on its way.
pub(super) struct Writing {
    pub field: Entity<TextareaState>,
    pub placeholder: String,
    /// Sent, and that machine hasn't said that it has it.
    pub sending: Vec<(u64, String)>,
    _sub: Subscription,
}

/// What a new chat begins with.
#[derive(Default)]
pub(super) struct New {
    pub folder: Option<MachineFolder>,
    pub agent: Option<HarnessId>,
}

pub(in super::super) struct ThereView {
    pub(super) store: Entity<AppStore>,
    pub(super) cue: Entity<crate::cue::CueView>,
    /// How wide the page is.
    pub(in super::super) width: f32,
    /// What was shown last.
    place: Option<Place>,
    /// In a narrow window: the threads, not the project's own chat.
    shows_threads: bool,
    /// The person folded or unfolded the resolved threads.
    shows_resolved: Option<bool>,
    pub(super) boxes: HashMap<String, Writing>,
    pub(super) sent: u64,
    pub(super) new: HashMap<String, New>,
    /// By machine: the folders last used there.
    pub(super) folders: HashMap<String, MachineFolders>,
    pub(super) forms: HashMap<RequestId, Entity<AskForm>>,
    /// What agents there want to change about their projects.
    pub(super) changes: HashMap<RequestId, Entity<ChangeCard>>,
    /// Answered, and that machine hasn't said what came of it.
    pub(super) answered: HashSet<RequestId>,
    watched: HashMap<ThreadId, Subscription>,
    /// The box of what is shown now takes the keys.
    wants_keys: bool,
    /// The person did something here, and the machine has been there since: a turn that ends now is seen.
    is_attended: bool,
    pub(super) terminals: Entity<TerminalsThere>,
    /// The pages with terminals under them, for as long as the window is there.
    drawers: HashSet<(String, String)>,
    slide: Slide,
    /// How high the page is, which says how high they may be.
    height: std::rc::Rc<std::cell::Cell<f32>>,
    /// While they are pulled: how high they were, and where the pointer took hold.
    pulled: Option<f32>,
    _subs: Vec<Subscription>,
}

/// The line over the terminals, as it is pulled.
#[derive(Clone)]
struct PullsTerminals {
    from: f32,
    at: std::rc::Rc<std::cell::Cell<f32>>,
}

impl Render for PullsTerminals {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        gpui_kit::Empty
    }
}

/// What a picture begins with, where an icon travels.
pub(super) const PICTURE_MARK: &str = "picture\n";

/// A project's icon: its stamp, or its picture if what came from there is one.
pub(super) fn project_picture(project: &MachineProject, size: f32, p: &Palette) -> AnyElement {
    let icon = project.icon.as_deref().unwrap_or_default();
    match icon.strip_prefix(PICTURE_MARK).and_then(picture_of) {
        Some(picture) => crate::project_icon::picture(picture.into(), size, p),
        None => {
            let stamp = loft_protocol::Stamp::named(icon).unwrap_or_default();
            crate::project_icon::stamp(stamp, size, p)
        }
    }
}

/// The picture in its letters, read once.
fn picture_of(letters: &str) -> Option<SafeImage> {
    use base64::Engine as _;
    use std::hash::{Hash as _, Hasher as _};
    thread_local! {
        static READ: std::cell::RefCell<HashMap<u64, Option<SafeImage>>> = Default::default();
    }
    const MOST: usize = 600;
    // Looked for with each frame, so not all of up to 64 KB is read: what is in a picture is summed up near its end.
    let (bytes, mut hasher) = (letters.as_bytes(), std::hash::DefaultHasher::new());
    bytes.len().hash(&mut hasher);
    bytes[bytes.len().saturating_sub(256)..].hash(&mut hasher);
    let step = (bytes.len() / 256).max(1);
    bytes.iter().step_by(step).for_each(|b| b.hash(&mut hasher));
    READ.with_borrow_mut(|read| {
        if read.len() >= MOST {
            read.clear();
        }
        let read = read.entry(hasher.finish()).or_insert_with(|| {
            let bytes = base64::prelude::BASE64_STANDARD.decode(letters).ok()?;
            let format = match bytes.get(..4)? {
                [0x89, b'P', b'N', b'G'] => gpui_kit::ImageFormat::Png,
                [0xFF, 0xD8, ..] => gpui_kit::ImageFormat::Jpeg,
                b"RIFF" => gpui_kit::ImageFormat::Webp,
                b"GIF8" => gpui_kit::ImageFormat::Gif,
                _ => return None,
            };
            SafeImage::small(format, bytes)
        });
        read.clone()
    })
}

/// In the order of the list, with their headings.
const GROUPS: [(&str, &str); 5] = [
    ("needsYou", "Needs you"),
    ("review", "Ready for you"),
    ("working", "Working"),
    ("idle", "Idle"),
    ("resolved", "Done"),
];

fn group_of(chat: &MachineChat) -> usize {
    let at = GROUPS.iter().position(|(name, _)| *name == chat.group);
    // (A word of a later Aere.)
    at.unwrap_or(3)
}

impl ThereView {
    pub fn new(store: Entity<AppStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let p = Palette::of(cx);
        let terminals = {
            let store = store.clone();
            cx.new(|cx| TerminalsThere::new(store, cx))
        };
        let subs = vec![
            cx.observe(&store, |this, _, cx| {
                this.shows_terminals(cx);
                cx.notify();
            }),
            cx.subscribe(&terminals, |this, _, strip: &Strip, cx| {
                // (On their own page the strip stays, with the button for a new one.)
                let is_page = this.scope(cx).is_none_or(|scope| scope.page.is_none());
                match strip {
                    Strip::Empty if is_page => {}
                    Strip::Empty | Strip::Closes => this.drawer(false, cx),
                }
            }),
            cx.observe_window_activation(window, |this, window, cx| {
                this.is_attended = window.is_window_active();
                cx.notify();
            }),
        ];
        Self {
            cue: cx.new(|cx| crate::cue::CueView::new(&p, cx)),
            store,
            width: 0.,
            place: None,
            shows_threads: false,
            shows_resolved: None,
            boxes: HashMap::new(),
            sent: 0,
            new: HashMap::new(),
            folders: HashMap::new(),
            forms: HashMap::new(),
            changes: HashMap::new(),
            answered: HashSet::new(),
            watched: HashMap::new(),
            wants_keys: false,
            is_attended: false,
            terminals,
            drawers: HashSet::new(),
            slide: Slide::default(),
            height: Default::default(),
            pulled: None,
            _subs: subs,
        }
    }

    pub(super) fn machine<'a>(&self, cx: &'a App) -> Option<&'a Machine> {
        let store = self.store.read(cx);
        store.other_machines.get(&store.place_shown()?.machine)
    }

    fn is_narrow(&self) -> bool {
        self.width < NARROW
    }

    /// The chats of the open place: its own, and the thread beside it.
    fn chats(&self, cx: &App) -> (Option<Chat>, Option<Chat>) {
        let store = self.store.read(cx);
        let there = &store.other_machines;
        let Some(Place { machine, what }) = store.place_shown() else {
            return (None, None);
        };
        let chat = |id: Option<&String>, project: Option<&String>, is_thread| Chat {
            machine: machine.clone(),
            project: project.cloned(),
            is_new: id.is_some_and(|id| there.unsent.contains(&ThreadId::there(machine, id))),
            id: id.cloned(),
            is_thread,
        };
        match what {
            What::Chat { id } => (Some(chat(Some(id), None, false)), None),
            What::Project { id, thread } => {
                let found = there.get(machine).and_then(|m| project(m, id));
                let own = found.and_then(|p| p.coordinator.as_ref());
                let own = found.map(|_| chat(own.map(|c| &c.id), Some(id), false));
                let thread = thread.as_ref().map(|t| chat(Some(t), Some(id), true));
                (own, thread)
            }
            What::Terminals => (None, None),
        }
    }

    // Terminals there

    /// Those of the open page, and where a new one starts. `None`: it has none.
    fn scope(&self, cx: &App) -> Option<Scope> {
        let store = self.store.read(cx);
        let place = store.place_shown()?;
        let machine = store.other_machines.get(&place.machine)?;
        let scope = |page, chats, chat, project| Scope {
            machine: machine.id.clone(),
            page,
            chats,
            chat,
            project,
        };
        Some(match &place.what {
            What::Terminals => scope(None, None, None, None),
            What::Chat { id } => {
                let is_new = ThreadId::there(&machine.id, id);
                if store.other_machines.unsent.contains(&is_new) {
                    return None;
                }
                let chats = HashSet::from([id.clone()]);
                scope(Some(id.clone()), Some(chats), Some(id.clone()), None)
            }
            What::Project { id, thread } => {
                let project = project(machine, id)?;
                let own = project.coordinator.as_ref().map(|c| c.id.clone());
                let threads = project.threads.iter().map(|t| t.id.clone());
                let chats = threads.chain(own.clone()).collect();
                let chat = thread.clone().or(own);
                scope(Some(id.clone()), Some(chats), chat, Some(id.clone()))
            }
        })
    }

    /// The page as it is remembered with its terminals.
    fn drawer_of(scope: &Scope) -> Option<(String, String)> {
        Some((scope.machine.clone(), scope.page.clone()?))
    }

    fn has_drawer(&self, cx: &App) -> bool {
        let page = self.scope(cx).and_then(|scope| Self::drawer_of(&scope));
        page.is_some_and(|page| self.drawers.contains(&page))
    }

    /// The terminals follow what is open. Away from it they are let go.
    fn shows_terminals(&mut self, cx: &mut Context<Self>) {
        let scope = self.scope(cx).filter(|scope| match Self::drawer_of(scope) {
            Some(page) => self.drawers.contains(&page),
            None => true,
        });
        self.terminals.update(cx, |terminals, cx| match scope {
            Some(scope) => terminals.show(scope, cx),
            None => terminals.leave(cx),
        });
    }

    fn drawer(&mut self, is_open: bool, cx: &mut Context<Self>) {
        let Some(page) = self.scope(cx).and_then(|scope| Self::drawer_of(&scope)) else {
            return;
        };
        match is_open {
            true => _ = self.drawers.insert(page),
            false => {
                self.drawers.remove(&page);
                self.wants_keys = true;
            }
        }
        self.shows_terminals(cx);
        cx.notify();
    }

    /// The person asked for one here: under this page, or on the terminals' own.
    pub(in super::super) fn brings_terminal(&mut self, cx: &mut Context<Self>) {
        self.drawer(true, cx);
        self.shows_terminals(cx);
        (self.terminals).update(cx, |terminals, cx| terminals.come_up(cx));
    }

    pub(in super::super) fn closes_terminal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.terminals.update(cx, |terminals, cx| {
            terminals.is_active() && terminals.close_front(window, cx)
        })
    }

    /// As high as the person pulled them, as far as there is room.
    fn drawer_height(&self, cx: &mut Context<Self>) -> f32 {
        let home = self.store.read(cx).paths().home.clone();
        let height = (self.pulled).unwrap_or_else(|| crate::owner::terminals(&home, cx).height);
        let most = match self.height.get() {
            0. => f32::MAX,
            page => (page * DRAWER_MOST).max(DRAWER_LEAST),
        };
        height.clamp(DRAWER_LEAST, most)
    }

    fn terminals_under(
        &mut self,
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let is_open = self.has_drawer(cx);
        let part = self.slide.update(is_open, window, cx);
        if part <= 0. {
            return None;
        }
        let height = self.drawer_height(cx);
        let pulls = PullsTerminals {
            from: height,
            at: Default::default(),
        };
        let grip = div()
            .id("terminals-grip")
            .absolute()
            .top(px(-GRIP / 2.))
            .left_0()
            .w_full()
            .h(px(GRIP))
            .cursor_row_resize()
            .occlude()
            .claims_press()
            .on_drag(pulls, |pulls, _, window, cx| {
                pulls.at.set(f32::from(window.mouse_position().y));
                cx.new(|_| pulls.clone())
            });
        Some(
            div()
                .relative()
                .flex_none()
                .w_full()
                .h(px(height * part))
                .border_t_1()
                .border_color(p.border)
                .child(
                    div()
                        .size_full()
                        .overflow_hidden()
                        .child(div().w_full().h(px(height)).child(self.terminals.clone())),
                )
                .child(grip)
                .into_any_element(),
        )
    }

    fn pulls_terminals(
        &mut self,
        event: &gpui_kit::DragMoveEvent<PullsTerminals>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pulls = event.drag(cx).clone();
        let height = pulls.from + pulls.at.get() - f32::from(event.event.position.y);
        self.pulled = Some(height);
        self.pulled = Some(self.drawer_height(cx));
        cx.notify();
    }

    /// The pointer let go of the line.
    fn pulled_terminals(&mut self, cx: &mut Context<Self>) {
        if let Some(height) = self.pulled.take() {
            let home = self.store.read(cx).paths().home.clone();
            let mut kept = crate::owner::terminals(&home, cx);
            kept.height = height;
            crate::owner::keep_terminals(&home, kept, cx);
            cx.notify();
        }
    }

    /// The button for them, over a chat that can have some.
    fn terminal_button(&self, p: &Palette, cx: &Context<Self>) -> Option<AnyElement> {
        let machine = self.machine(cx).filter(|m| terminals::is_offered(m))?;
        self.scope(cx).filter(|scope| scope.page.is_some())?;
        let is_open = self.has_drawer(cx);
        let tip = format!("Terminal on {}", machine.name);
        let button = buttons::glyph("there-terminal")
            .size(px(28.))
            .when(is_open, |d| d.bg(p.hover))
            .child(ink::mark(&aere_ink::TERMINAL, p.foreground))
            .tip(tip)
            .on_click(cx.listener(move |this, _, _, cx| match is_open {
                true => this.drawer(false, cx),
                false => this.brings_terminal(cx),
            }));
        #[cfg(all(test, feature = "test-support"))]
        let button = button.debug_selector(|| "terminal there".into());
        Some(button.into_any_element())
    }

    /// Before it is drawn: what is on the screen now gets a box, and what went is let go.
    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let place = self.store.read(cx).place_shown().cloned();
        let (own, thread) = self.chats(cx);
        let is_other = place != self.place;
        let (mut is_new_page, mut had_keys) = (false, false);
        if is_other {
            let project = |place: &Option<Place>| match place {
                Some(Place {
                    machine,
                    what: What::Project { id, .. },
                }) => Some((machine.clone(), id.clone())),
                _ => None,
            };
            let is_same_project =
                project(&place).is_some() && project(&place) == project(&self.place);
            is_new_page = !is_same_project;
            had_keys = self.boxes.values().any(|writing| {
                let field = writing.field.read(cx);
                field.focus_handle(cx).is_focused(window)
            });
            // (From a thread one comes back to the threads.)
            self.shows_threads = thread.is_some() || is_same_project && self.shows_threads;
            if !is_same_project {
                self.shows_resolved = None;
            }
            self.is_attended = window.is_window_active();
            if let Some(new) = own.as_ref().filter(|chat| chat.is_new) {
                self.look_for_folders(&new.machine.clone(), window, cx);
            }
            self.place = place;
        }
        // (It was known by its project until that machine said which chat it is.)
        if let Some(own) = own
            .as_ref()
            .filter(|chat| chat.is_coordinator() && chat.id.is_some())
        {
            let before = Chat {
                id: None,
                ..own.clone()
            };
            self.move_box(&before.key(), &own.key(), window, cx);
        }
        for chat in [&own, &thread].into_iter().flatten() {
            self.box_of(chat, window, cx);
            let Some(id) = chat.there() else { continue };
            let entity = self.store.read(cx).other_machines.thread(&id).cloned();
            if let Some(entity) = entity {
                (self.watched.entry(id))
                    .or_insert_with(|| cx.observe(&entity, |_, _, cx| cx.notify()));
            }
        }
        let open: Vec<_> = [&own, &thread].into_iter().flatten().cloned().collect();
        let ids: Vec<_> = open.iter().filter_map(Chat::there).collect();
        self.watched.retain(|id, _| ids.contains(id));
        let keys: Vec<_> = open.iter().map(Chat::key).collect();
        self.boxes.retain(|key, writing| {
            let is_empty = writing.field.read(cx).value().trim().is_empty();
            keys.contains(key) || !is_empty || !writing.sending.is_empty()
        });
        self.new.retain(|key, _| keys.contains(key));
        let chat = thread.as_ref().or(own.as_ref());
        let is_seen = thread.is_some() || !self.is_narrow() || !self.shows_threads;
        // (Back from a thread the keys go on only if they were there.)
        if is_other && (thread.is_some() || is_new_page || had_keys)
            || std::mem::take(&mut self.wants_keys)
        {
            self.focus_box(chat.filter(|_| is_seen), window, cx);
        }
        self.look_at(&ids, window, cx);
    }

    /// What ended while the person was looking has been seen.
    fn look_at(&mut self, chats: &[ThreadId], window: &Window, cx: &mut Context<Self>) {
        let is_on = self.machine(cx).is_some_and(Machine::is_on);
        self.is_attended &= is_on && window.is_window_active();
        if !self.is_attended {
            return;
        }
        let store = self.store.read(cx);
        let there = &store.other_machines;
        let is_unseen = |id: &&ThreadId| there.state(id).is_some_and(|state| state.is_unseen);
        let unseen: Vec<_> = chats.iter().filter(is_unseen).cloned().collect();
        if !unseen.is_empty() {
            let store = self.store.downgrade();
            cx.defer(move |cx| {
                _ = store.update(cx, |s, cx| unseen.iter().for_each(|id| s.see_there(id, cx)));
            });
        }
    }

    fn attend(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !self.is_attended && window.is_window_active() {
            self.is_attended = true;
            cx.notify();
        }
    }

    pub(super) fn focus_box(
        &mut self,
        chat: Option<&Chat>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(writing) = chat.and_then(|chat| self.boxes.get(&chat.key())) {
            writing
                .field
                .update(cx, |field, cx| field.focus(window, cx));
        }
    }

    fn move_box(&mut self, from: &str, to: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut writing) = self.boxes.remove(from) else {
            return;
        };
        if let Some(mut older) = self.boxes.remove(to) {
            // What was typed in it before comes first.
            let before = older.field.read(cx).value();
            if !before.trim().is_empty() {
                let now = writing.field.read(cx).value();
                let both = match now.is_empty() {
                    true => before.to_string(),
                    false => format!("{before}\n{now}"),
                };
                writing
                    .field
                    .update(cx, |field, cx| field.set_value(both, window, cx));
            }
            older.sending.append(&mut writing.sending);
            writing.sending = older.sending;
        }
        self.boxes.insert(to.to_owned(), writing);
    }

    pub(super) fn box_of(
        &mut self,
        chat: &Chat,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TextareaState> {
        let key = chat.key();
        if let Some(writing) = self.boxes.get(&key) {
            return writing.field.clone();
        }
        let field = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 12)
                .submit_on_enter(true)
        });
        let sub = cx.subscribe_in(
            &field,
            window,
            |this, field, event, window, cx| match event {
                InputEvent::PressEnter { shift: false, .. } => {
                    let now = cx.background_executor().now();
                    let just_came = this.store.read(cx).requests_just_came.clone();
                    if just_came.borrow_mut().is_enter_of_before(now) {
                        return;
                    }
                    let (own, thread) = this.chats(cx);
                    let mut chats = [own, thread].into_iter().flatten();
                    let is_its = |chat: &Chat| {
                        let writing = this.boxes.get(&chat.key());
                        writing.is_some_and(|writing| writing.field == *field)
                    };
                    if let Some(chat) = chats.find(is_its) {
                        this.send(&chat, window, cx);
                    }
                }
                InputEvent::Change => {
                    this.attend(window, cx);
                    cx.notify();
                }
                _ => {}
            },
        );
        let writing = Writing {
            field: field.clone(),
            placeholder: String::new(),
            sending: Vec::new(),
            _sub: sub,
        };
        self.boxes.insert(key, writing);
        field
    }

    /// The innermost thing closes. `false`: nothing was open.
    pub(in super::super) fn back(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(place) = self.store.read(cx).place_shown().cloned() else {
            return false;
        };
        let What::Project { id, thread } = place.what else {
            return false;
        };
        if thread.is_some() {
            let what = What::Project { id, thread: None };
            let machine = place.machine;
            (self.store).update(cx, |s, cx| s.open_place(Place { machine, what }, cx));
            return true;
        }
        if self.is_narrow() && self.shows_threads {
            self.shows_threads = false;
            self.wants_keys = true;
            cx.notify();
            return true;
        }
        false
    }

    // The strip over it

    /// What goes over the chat, right of the button for the sidebar.
    pub(in super::super) fn header(
        &mut self,
        end: f32,
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.follow(window, cx);
        let (own, thread) = self.chats(cx);
        let has_panel =
            matches!(&self.place, Some(place) if matches!(place.what, What::Project { .. }));
        let is_narrow = self.is_narrow();
        let shows_chat = !has_panel || !is_narrow || !self.shows_threads;
        let shows_panel = has_panel && (!is_narrow || self.shows_threads);
        let chat_end = if shows_panel { 16. } else { end.max(16.) };
        h_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .when(shows_chat, |d| {
                d.child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .pr(px(chat_end))
                        .items_center()
                        .child(self.name(own.as_ref(), p, cx)),
                )
            })
            .when(shows_panel, |d| {
                d.child(self.panel_header(thread.as_ref(), end, p, cx))
            })
            .into_any_element()
    }

    /// The machines that chat's agent works on from there.
    fn works_on(&self, chat: Option<&Chat>, p: &Palette, cx: &App) -> Option<AnyElement> {
        let id = chat?.there()?;
        let on = &self.store.read(cx).other_machines.state(&id)?.on_machines;
        super::super::works_on::chip(&id, on, self.is_narrow(), &self.store, p, cx)
    }

    /// The project's or the chat's name, and where it is.
    fn name(&self, own: Option<&Chat>, p: &Palette, cx: &Context<Self>) -> AnyElement {
        let store = self.store.read(cx);
        let there = &store.other_machines;
        let Some(place) = store.place_shown() else {
            return div().into_any_element();
        };
        let Some(machine) = there.get(&place.machine) else {
            return div().into_any_element();
        };
        if place.what == What::Terminals {
            let picture = picture::picture(&machine.kind, &machine.name, 24., p.dark);
            let name = div().truncate().child(machine.name.clone());
            return h_flex()
                .flex_1()
                .min_w_0()
                .gap(px(10.))
                .items_center()
                .child(div().flex_none().w(px(24.)).child(picture))
                .child(
                    ink::title(17.)
                        .min_w_0()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(name),
                )
                .into_any_element();
        }
        let mut about = "This chat\u{2019}s agent and files are on";
        let mut threads = None;
        let (picture, name) = match &place.what {
            What::Project { id, .. } => {
                about = "This project\u{2019}s agents and files are on";
                let project = project(machine, id);
                threads = project.filter(|_| self.is_narrow()).map(|project| {
                    let waiting = project.threads.iter().filter(|t| t.needs_you()).count();
                    match waiting {
                        0 => "Threads".to_owned(),
                        n => format!("Threads \u{00B7} {n} need you"),
                    }
                });
                (
                    project.map(|project| project_picture(project, 22., p)),
                    project.map_or_else(
                        || "This project isn\u{2019}t there any more".to_owned(),
                        |project| project.name.clone(),
                    ),
                )
            }
            What::Terminals => (None, String::new()),
            What::Chat { id } => {
                let id = ThreadId::there(&place.machine, id);
                let (row, state) = (store.known_there(&id), there.state(&id));
                let agent = (row.map(|row| row.agent.0.clone()))
                    .or_else(|| state.map(|state| state.agent.clone()));
                let title = row.map(|row| row.title.clone());
                let title = title.or_else(|| state.map(|state| state.title.clone()));
                let is_new = own.is_some_and(|chat| chat.is_new);
                let other = if is_new { "New chat" } else { "Chat" };
                (
                    agent
                        .filter(|agent| !agent.is_empty())
                        .map(|agent| crate::brand::agent_logo(&agent, px(20.), p)),
                    title
                        .filter(|title| !title.is_empty())
                        .unwrap_or_else(|| other.into()),
                )
            }
        };
        let tip = format!("{about} {}.", machine.name);
        let chip = h_flex()
            .id("on-machine")
            .flex_shrink(1.)
            .min_w(px(30.))
            .h(px(26.))
            .pl(px(9.))
            .pr(px(8.))
            .gap(px(5.))
            .items_center()
            .rounded(px(12.))
            .border(px(1.3))
            .border_color(p.border)
            .bg(p.elevated)
            .text_size(side_rows::words(12.))
            .font_weight(FontWeight::MEDIUM)
            .child(div().flex_none().w(px(20.)).child(picture::picture(
                &machine.kind,
                &machine.name,
                20.,
                p.dark,
            )))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .child(format!("On {}", machine.name)),
            )
            .tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
            });
        let folder = own
            .filter(|chat| chat.is_new)
            .map(|chat| self.folder_button(chat, cx));
        h_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .gap(px(10.))
            .items_center()
            .children(picture)
            .child(
                ink::title(17.)
                    .min_w_0()
                    .max_w(gpui_kit::relative(0.6))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(div().truncate().child(name)),
            )
            .child(chip)
            .children(self.works_on(own, p, cx))
            .child(div().flex_1())
            .children(self.terminal_button(p, cx))
            .children(folder)
            .children(threads.map(|title| {
                let button = buttons::soft("there-threads")
                    .low()
                    .h(px(26.))
                    .label(title)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.shows_threads = true;
                        cx.notify();
                    }));
                #[cfg(all(test, feature = "test-support"))]
                let button = button.debug_selector(|| "threads there".into());
                button
            }))
            .into_any_element()
    }

    fn panel_header(
        &self,
        open: Option<&Chat>,
        end: f32,
        p: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let store = self.store.read(cx);
        let known = (open.and_then(Chat::there)).and_then(|id| store.known_there(&id).cloned());
        let title = match (&known, open) {
            (Some(chat), _) => chat.title.clone(),
            (None, Some(_)) => "Thread".into(),
            (None, None) => "Threads".into(),
        };
        let has_back = open.is_some() || self.is_narrow();
        let logo = known.map(|chat| crate::brand::agent_logo(chat.agent.as_str(), px(18.), p));
        h_flex()
            .h_full()
            .map(|d| match self.is_narrow() {
                true => d.flex_1().min_w_0(),
                false => d
                    .flex_none()
                    .w(px(PANEL))
                    .bg(p.elevated)
                    .border_l_1()
                    .border_color(p.border),
            })
            .pl(px(12.))
            .pr(px(end.max(16.)))
            .gap(px(6.))
            .items_center()
            .when(has_back, |d| {
                let tip = "Back to the threads (Esc)";
                let back = div()
                    .id("there-back")
                    .flex_none()
                    .size(px(28.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(7.))
                    .cursor_pointer()
                    .hover(|d| d.bg(p.hover))
                    .says("Back to the threads")
                    .child(Icon::new(IconName::ChevronLeft).size(px(16.)))
                    .claims_press()
                    .on_click(cx.listener(|this, _, _, cx| _ = this.back(cx)))
                    .when(open.is_some(), |d| {
                        d.tooltip(move |window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(tip).build(window, cx)
                        })
                    });
                #[cfg(all(test, feature = "test-support"))]
                let back = back.debug_selector(|| "back to the threads".into());
                d.child(back)
            })
            .children(logo)
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(side_rows::words(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .children(self.works_on(open, p, cx))
            .into_any_element()
    }

    // Where a new chat works

    fn look_for_folders(&mut self, machine: &str, window: &Window, cx: &mut Context<Self>) {
        let (page, key) = (cx.weak_entity(), machine.to_owned());
        let handle = window.window_handle();
        self.store.update(cx, |s, cx| {
            let act = MachineAct::Folders { path: None };
            s.act_there(machine, act, cx, move |_, result, cx| {
                if let Ok(Response::MachineFolders { folders }) = result {
                    cx.defer(move |cx| {
                        _ = handle.update(cx, |_, _, cx| {
                            _ = page.update(cx, |page, cx| {
                                page.folders.insert(key, folders);
                                cx.notify();
                            });
                        });
                    });
                }
            });
        });
    }

    fn folder_button(&self, chat: &Chat, cx: &Context<Self>) -> AnyElement {
        let key = chat.key();
        let picked = self.new.get(&key).and_then(|new| new.folder.clone());
        let title = picked.as_ref().map_or("No Folder", |folder| &folder.name);
        let title = SharedString::from(crate::command_text::line(title, 40));
        let (page, machine) = (cx.weak_entity(), chat.machine.clone());
        let button = buttons::pop_up("there-folder")
            .max_w(px(220.))
            .h(px(28.))
            .icon(Icon::new(IconName::Folder))
            .label(title);
        #[cfg(all(test, feature = "test-support"))]
        let button = button.debug_selector(|| "folder there".into());
        button
            .dropdown_menu_with_anchor(gpui_kit::Anchor::TopRight, move |menu, _, cx| {
                let Some(view) = page.upgrade() else {
                    return menu;
                };
                let folders = view.read(cx).folders.get(&machine);
                let recent = folders.map_or(&[][..], |f| &f.recent);
                let mut offered: Vec<_> = recent.iter().take(FOLDERS).cloned().collect();
                if let Some(picked) = &picked
                    && !offered.iter().any(|folder| folder.path == picked.path)
                {
                    offered.insert(0, picked.clone());
                }
                let pick = |folder: Option<MachineFolder>| {
                    let (page, key) = (page.clone(), key.clone());
                    move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut App| {
                        let (key, folder) = (key.clone(), folder.clone());
                        _ = page.update(cx, |page, cx| page.pick_folder(key, folder, window, cx));
                    }
                };
                let is_picked = |path: &str| picked.as_ref().is_some_and(|f| f.path == path);
                let mut menu = menu.item(
                    PopupMenuItem::new("No Folder")
                        .checked(picked.is_none())
                        .on_click(pick(None)),
                );
                for folder in offered {
                    let name = crate::command_text::line(&folder.name, 60);
                    menu = menu.item(
                        PopupMenuItem::new(name)
                            .checked(is_picked(&folder.path))
                            .on_click(pick(Some(folder))),
                    );
                }
                let home = folders.and_then(|f| f.path.clone());
                let (page, key, machine) = (page.clone(), key.clone(), machine.clone());
                let beside = picked.as_ref().and_then(|f| make::parent(&f.path));
                menu.separator().item(
                    PopupMenuItem::new("Choose Another Folder\u{2026}").on_click(
                        move |_, window, cx| {
                            let Some(view) = page.upgrade() else { return };
                            let store = view.read(cx).store.clone();
                            let (page, key) = (page.clone(), key.clone());
                            make::choose_folder(
                                &store,
                                &machine,
                                beside.clone(),
                                home.clone(),
                                window,
                                cx,
                                move |folder, window, cx| {
                                    let key = key.clone();
                                    _ = page.update(cx, |page, cx| {
                                        page.pick_folder(key, Some(folder), window, cx);
                                    });
                                },
                            );
                        },
                    ),
                )
            })
            .into_any_element()
    }

    fn pick_folder(
        &mut self,
        key: String,
        folder: Option<MachineFolder>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.new.entry(key).or_default().folder = folder;
        let (own, _) = self.chats(cx);
        self.focus_box(own.as_ref(), window, cx);
        cx.notify();
    }

    // Its threads

    fn threads(&self, p: &Palette, cx: &Context<Self>) -> AnyElement {
        let store = self.store.read(cx);
        let (Some(machine), Some(Place { what, .. })) = (self.machine(cx), store.place_shown())
        else {
            return div().into_any_element();
        };
        let What::Project { id, .. } = what else {
            return div().into_any_element();
        };
        let threads = project(machine, id).map_or(&[][..], |project| &project.threads);
        if threads.is_empty() {
            let words = "Threads the coordinator starts show up here.";
            return v_flex()
                .size_full()
                .p(px(24.))
                .items_center()
                .justify_center()
                .text_center()
                .text_size(side_rows::words(12.5))
                .text_color(p.muted_foreground)
                .child(words)
                .into_any_element();
        }
        let mut groups: [Vec<&MachineChat>; 5] = Default::default();
        for thread in threads {
            groups[group_of(thread)].push(thread);
        }
        let done = GROUPS.len() - 1;
        let is_all_done = groups[..done].iter().all(Vec::is_empty);
        let shows_done = self.shows_resolved.unwrap_or(is_all_done);
        let mut rows = Vec::new();
        for (at, threads) in groups.iter_mut().enumerate() {
            if threads.is_empty() {
                continue;
            }
            // The newest first.
            threads.sort_by_key(|t| std::cmp::Reverse(t.at_ms.unwrap_or(i64::MAX)));
            rows.push(Line::Heading(at, threads.len()));
            if at != done || shows_done {
                rows.extend(threads.iter().map(|t| Line::Thread(Box::new((*t).clone()))));
            }
        }
        let sizes = rows.iter().map(|row| match row {
            Line::Heading(..) => gpui_kit::size(px(0.), px(THREAD_HEADING)),
            Line::Thread(_) => gpui_kit::size(px(0.), px(THREAD_ROW)),
        });
        let sizes = std::rc::Rc::new(sizes.collect::<Vec<_>>());
        let is_on = machine.is_on();
        gpui_kit::component::v_virtual_list(
            cx.entity(),
            "threads-there",
            sizes,
            move |this, range, _, cx| {
                let p = Palette::of(cx);
                let rows = rows.get(range).unwrap_or_default().iter();
                rows.map(|row| match row {
                    Line::Heading(at, count) => {
                        this.thread_heading(*at, *count, shows_done, &p, cx)
                    }
                    Line::Thread(chat) => this.thread_row(chat, is_on, &p, cx),
                })
                .collect::<Vec<_>>()
            },
        )
        .size_full()
        .into_any_element()
    }

    fn thread_heading(
        &self,
        at: usize,
        count: usize,
        shows_done: bool,
        p: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let is_done = at == GROUPS.len() - 1;
        let color = if at == 0 { p.red } else { p.muted_foreground };
        let icon = match shows_done {
            true => IconName::ChevronDown,
            false => IconName::ChevronRight,
        };
        h_flex()
            .id(("heading-there", at))
            .h(px(THREAD_HEADING))
            .px(px(9.))
            .pb(px(6.))
            .gap(px(5.))
            .items_end()
            .text_sm()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(color)
            .child(GROUPS[at].1)
            .when(!is_done, |d| d.heads(GROUPS[at].1, 2))
            .when(is_done, |d| {
                let d = d.unfolds(format!("{}, {count}", GROUPS[at].1), shows_done);
                d.child(format!("{count}"))
                    .child(Icon::new(icon).small())
                    .cursor_pointer()
                    .claims_press()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.shows_resolved = Some(!shows_done);
                        cx.notify();
                    }))
            })
            .into_any_element()
    }

    fn thread_row(
        &self,
        chat: &MachineChat,
        is_on: bool,
        p: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let id = chat.id.clone();
        let title = chat.title.clone();
        let branch = chat.branch.clone().map(|branch| {
            let (tip, copied) = (format!("Copy {branch}"), branch.clone());
            h_flex()
                .id(SharedString::from(format!("branch-there-{id}")))
                .min_w_0()
                .max_w(px(130.))
                .px(px(6.))
                .py(px(3.))
                .gap(px(4.))
                .items_center()
                .rounded(px(7.))
                .text_xs()
                .text_color(p.muted_foreground)
                .hover(|d| d.bg(p.hover))
                .says(tip.clone())
                .child(Icon::new(IconName::GitBranch).xsmall())
                .child(div().min_w_0().truncate().child(branch))
                .tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                })
                .claims_press()
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(copied.clone()));
                    crate::reader::notes(format!("Copied {copied}"));
                    window.push_notification(format!("Copied {copied}"), cx);
                })
        });
        let pulls = chat.pulls.iter().enumerate().map(|(at, url)| {
            let number = url
                .rsplit('/')
                .find(|part| !part.is_empty())
                .unwrap_or_default();
            let is_number = !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit());
            let title = match is_number {
                true => format!("#{}", crate::command_text::line(number, 10)),
                false => "Pull request".into(),
            };
            let url = url.clone();
            let leads = SharedString::from(url.clone());
            h_flex()
                .id(SharedString::from(format!("pull-there-{id}-{at}")))
                .flex_none()
                .px(px(6.))
                .py(px(3.))
                .gap(px(4.))
                .items_center()
                .rounded(px(7.))
                .text_xs()
                .text_color(p.muted_foreground)
                .cursor_pointer()
                .hover(|d| d.bg(p.hover))
                .says(format!("Pull request {title}"))
                .child(Icon::new(IconName::GitPullRequest).xsmall())
                .child(title)
                // (Where it leads, before it is pressed.)
                .tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(leads.clone()).build(window, cx)
                })
                .claims_press()
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    crate::file_links::open_outside(&url, cx);
                })
        });
        let asks = is_on && chat.needs_you();
        let row = h_flex()
            .id(SharedString::from(format!("thread-there-{id}")))
            .h(px(THREAD_ROW))
            .px(px(9.))
            .gap(px(11.))
            .items_center()
            .rounded(px(aere_ink::Corners::Row.radius()))
            .cursor_pointer()
            .hover(|d| d.bg(p.hover))
            .when(!is_on, |d| d.opacity(0.6))
            .says(match chat.line.is_empty() {
                true => title.clone(),
                false => format!("{title}, {}", chat.line),
            })
            .when(asks, |d| d.aria_value("needs you"))
            .child(div().flex_none().child(crate::brand::agent_logo(
                chat.agent.as_str(),
                px(18.),
                p,
            )))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .when(chat.is_unseen, |d| d.font_weight(FontWeight::SEMIBOLD))
                            .child(title),
                    )
                    .when(!chat.line.is_empty(), |d| {
                        d.child(
                            div()
                                .truncate()
                                .text_sm()
                                .text_color(if asks { p.red } else { p.muted_foreground })
                                .child(chat.line.clone()),
                        )
                    }),
            )
            .children(pulls)
            .children(branch)
            .when(asks, |d| d.child(ink::needs_you(p)))
            .on_click(cx.listener(move |this, _, _, cx| this.open_thread(&id, cx)));
        #[cfg(all(test, feature = "test-support"))]
        let row = {
            let title = chat.title.clone();
            row.debug_selector(move || format!("thread {title} there"))
        };
        row.into_any_element()
    }

    fn open_thread(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(place) = self.place.clone() else {
            return;
        };
        let id = ThreadId::there(&place.machine, id);
        self.shows_threads = true;
        self.store.update(cx, |s, cx| s.open_there(&id, cx));
    }

    fn banner(&self, p: &Palette, cx: &Context<Self>) -> Option<Div> {
        let machine = self.machine(cx)?;
        let (words, help) = said::banner(machine, now_ms())?;
        let id = machine.id.clone();
        Some(
            h_flex()
                .flex_none()
                .w_full()
                .px(px(20.))
                .py(px(8.))
                .gap(px(12.))
                .items_center()
                .bg(p.muted)
                .text_size(side_rows::words(12.5))
                .child(div().flex_1().min_w_0().child(words))
                .children(help.map(|help| {
                    let button = buttons::soft("there-help")
                        .on_row()
                        .label(help.title())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            dialogs::help(&this.store, &id, help, window, cx);
                        }));
                    #[cfg(all(test, feature = "test-support"))]
                    let button = button.debug_selector(|| "help there".into());
                    button
                })),
        )
    }
}

enum Line {
    /// Which, and how many threads are under it.
    Heading(usize, usize),
    Thread(Box<MachineChat>),
}

impl Render for ThereView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        self.follow(window, cx);
        let (own, thread) = self.chats(cx);
        let is_project =
            matches!(&self.place, Some(place) if matches!(place.what, What::Project { .. }));
        let is_narrow = self.is_narrow();
        let shows_chat = !is_project || !is_narrow || !self.shows_threads;
        let shows_panel = is_project && (!is_narrow || self.shows_threads);
        let is_terminals = matches!(&self.place, Some(place) if place.what == What::Terminals);
        self.shows_terminals(cx);
        // (A page of terminals says itself what is in the way.)
        let banner = self.banner(&p, cx).filter(|_| !is_terminals);
        let under = match shows_chat && !is_terminals {
            true => self.terminals_under(&p, window, cx),
            false => None,
        };
        let main = (shows_chat).then(|| match &own {
            _ if is_terminals => self.terminals.clone().into_any_element(),
            Some(chat) => self.chat(chat, &p, window, cx),
            None => div().flex_1().into_any_element(),
        });
        let panel = shows_panel.then(|| {
            let inside = match &thread {
                Some(chat) => self.chat(chat, &p, window, cx),
                None => self.threads(&p, cx),
            };
            v_flex()
                .h_full()
                .min_h_0()
                .map(|d| match is_narrow {
                    true => d.flex_1().min_w_0(),
                    false => d
                        .flex_none()
                        .w(px(PANEL))
                        .bg(p.elevated)
                        .border_l_1()
                        .border_color(p.border),
                })
                .when(thread.is_none(), |d| d.px(px(11.)))
                .child(inside)
        });
        let height = self.height.clone();
        v_flex()
            .id("there-page")
            .relative()
            .size_full()
            .border_t_1()
            .border_color(p.border)
            .on_scroll(cx.listener(|this, _, window, cx| this.attend(window, cx)))
            .capture_any_mouse_down(cx.listener(|this, _, window, cx| this.attend(window, cx)))
            .on_drag_move(cx.listener(Self::pulls_terminals))
            .capture_any_mouse_up(cx.listener(|this, _, _, cx| this.pulled_terminals(cx)))
            .child(
                gpui_kit::canvas(
                    move |bounds, _, _| height.set(f32::from(bounds.size.height)),
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .children(banner)
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .items_start()
                    .children(main.map(|main| {
                        v_flex()
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .min_h_0()
                            .child(div().relative().flex_1().min_h_0().w_full().child(main))
                            .children(under)
                    }))
                    .children(panel),
            )
    }
}
