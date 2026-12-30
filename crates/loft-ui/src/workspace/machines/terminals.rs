// Changed for Aere Agents: new here.
//! The terminals of another machine: under a chat or a project's page there, and all of them on a page of their own.
//!
//! - [`Tabs`]: which of them stand in the strip, and which is in front. No window and no line, so that it can be tried without either.
//! - [`Hold`]: who uses a terminal, and how large it is.
//! - [`ScreenThere`]: one of them on the screen.
//! - [`TerminalsThere`]: the strip, the one in front, and what stands in the way of it.
//!
//! What a terminal says comes from another machine, and from whatever runs there. It puts nothing on the clipboard here and shows no picture,
//! and only the web's addresses can be pressed in it.

use super::super::*;
use super::*;
use super::{dialogs, said};
use crate::owner;
use crate::store::request_in;
use gpui_kit::{Focusable as _, MouseButton, Task};
use loft_protocol::{
    MachineState, MachineTerminal, TerminalLook, TerminalOver, TerminalThereAct as Act,
    TerminalTold,
};
#[cfg(not(all(test, feature = "test-support")))]
use loft_terminal::TerminalView;
use loft_terminal::{Ink, TerminalEvent};
use std::time::Duration;
use web_time::Instant;

/// Dark whatever the window is: a terminal's programs choose their colours for that.
const INK: Ink = Ink {
    paper: 0x1B1A18,
    ink: 0xEDEAE0,
    picked: 0x4A4740,
    colors: [
        0x3A3833, 0xE5675F, 0x8FBF7A, 0xDDB45C, 0x7FA9D8, 0xC792C2, 0x7FBFB5, 0xCFCABD, 0x8A857A,
        0xFF8A80, 0xA9D695, 0xF0CB7A, 0x9FC3EC, 0xDDAEDA, 0x9CD8CE, 0xF7F4EA,
    ],
};
const RAISED: u32 = 0x2E2C28;
const QUIET: u32 = 0xB9B5AA;
const TYPE: f32 = 12.5;

const BAR: f32 = 40.;
const TAB: f32 = 30.;
const TAB_MOST: f32 = 220.;
/// Tabs get narrower together before one goes out of sight.
const TAB_LEAST: f32 = 44.;
/// What ends sooner than this ended before it could be read: what it wrote says why.
const AT_ONCE: Duration = Duration::from_secs(3);
/// While a window is being pulled, the other machine hears only where it stops.
const PULLING: Duration = Duration::from_millis(80);
/// So much may come faster than it is shown.
const MOST_WAITING: usize = 8 * 1024 * 1024;

/// What of a machine's terminals is shown, and where a new one starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Scope {
    pub machine: String,
    /// The page they are under. `None`: a page of their own, with all of them.
    pub page: Option<String>,
    /// `None`: all there are.
    pub chats: Option<HashSet<String>>,
    /// The chat whose folder a new one starts in.
    pub chat: Option<String>,
    /// All of a project's are shown, and a new one starts in its folder while there is no chat. Without either: in the home folder there.
    pub project: Option<String>,
}

impl Scope {
    fn has(&self, terminal: &MachineTerminal) -> bool {
        let Some(chats) = &self.chats else {
            return true;
        };
        terminal.chat.as_ref().is_some_and(|c| chats.contains(c))
            || self.project.is_some() && terminal.project == self.project
    }

    fn page(&self) -> (String, Option<String>) {
        (self.machine.clone(), self.page.clone())
    }
}

/// The tabs of the strip.
#[derive(Default)]
struct Tabs {
    /// Opened here, and not listed by its machine yet.
    pending: Vec<MachineTerminal>,
    /// Ended as soon as they began.
    kept: Vec<MachineTerminal>,
    /// As they were listed last: when one ends, the list says so before the terminal itself does.
    listed: HashMap<String, MachineTerminal>,
    /// Closed here, and still listed.
    closing: HashSet<String>,
    selected: Option<String>,
    /// By page: what was in front there.
    fronts: HashMap<(String, Option<String>), String>,
}

impl Tabs {
    /// Another page, or another chat of it.
    fn turn(&mut self, from: &Scope, to: &Scope) {
        if from.machine != to.machine {
            self.pending.clear();
            self.kept.clear();
            self.closing.clear();
            self.listed.clear();
        } else if from.chats != to.chats {
            self.pending.retain(|t| to.has(t));
            self.kept.retain(|t| to.has(t));
        }
        if from.page() != to.page() {
            self.selected = self.fronts.get(&to.page()).cloned();
        }
    }

    /// Its machine's list changed. `on_screen`: those that have a screen here.
    fn hears(&mut self, there: &[MachineTerminal], on_screen: &[String]) {
        let is_there = |id: &str| there.iter().any(|t| t.id == id);
        for terminal in there {
            self.listed.insert(terminal.id.clone(), terminal.clone());
        }
        self.listed
            .retain(|id, _| is_there(id) || on_screen.contains(id));
        self.pending.retain(|t| !is_there(&t.id));
        self.closing.retain(|id| is_there(id));
    }

    /// Those there are, the one opened last at the end. `live`: whose screen hasn't heard that they are over.
    fn shown(
        &self,
        scope: &Scope,
        there: &[MachineTerminal],
        live: &[String],
    ) -> Vec<MachineTerminal> {
        let is_shown = |t: &&MachineTerminal| scope.has(t) && !self.closing.contains(&t.id);
        let mut all: Vec<_> = there.iter().filter(is_shown).cloned().collect();
        let mut ending: Vec<_> = (live.iter())
            .filter_map(|id| self.listed.get(id))
            .filter(is_shown)
            .collect();
        ending.sort_by_key(|t| t.began_ms);
        for more in ending.into_iter().chain(&self.kept).chain(&self.pending) {
            if !all.iter().any(|t| t.id == more.id) {
                all.push(more.clone());
            }
        }
        all
    }

    fn select(&mut self, scope: &Scope, id: Option<String>) {
        if let Some(id) = &id {
            self.fronts.insert(scope.page(), id.clone());
        }
        self.selected = id;
    }

    /// One of those that are shown is in front.
    fn settle(&mut self, scope: &Scope, shown: &[MachineTerminal]) {
        let is_shown = |id: &&String| shown.iter().any(|t| t.id == **id);
        if self.selected.as_ref().filter(is_shown).is_none() {
            let last = shown.last().map(|t| t.id.clone());
            self.select(scope, last);
        }
    }

    /// It is over. `shown`: as it was with it. The next one comes in front.
    fn gone(
        &mut self,
        scope: &Scope,
        id: &str,
        there: &[MachineTerminal],
        shown: &[MachineTerminal],
    ) {
        self.pending.retain(|t| t.id != id);
        self.kept.retain(|t| t.id != id);
        self.listed.remove(id);
        // (Its machine's list says so a moment later.)
        if there.iter().any(|t| t.id == id) {
            self.closing.insert(id.to_owned());
        }
        if self.selected.as_deref() == Some(id) {
            let at = shown.iter().position(|t| t.id == id).unwrap_or_default();
            let left: Vec<_> = shown.iter().filter(|t| t.id != id).collect();
            let next = left.get(at).or(left.last()).map(|t| t.id.clone());
            self.select(scope, next);
        }
    }

    /// It ended as soon as it began: its own words stay, "command not found" or a start-up file that ends the shell.
    fn keep(&mut self, scope: &Scope, id: &str) {
        let known = self.pending.iter().position(|t| t.id == id);
        let terminal = known
            .map(|at| self.pending.remove(at))
            .or_else(|| self.listed.get(id).cloned())
            .unwrap_or_else(|| new_one(id.to_owned(), scope));
        if !self.kept.iter().any(|t| t.id == id) {
            self.kept.push(terminal);
        }
    }
}

fn new_one(id: String, scope: &Scope) -> MachineTerminal {
    MachineTerminal {
        id,
        name: "Terminal".into(),
        chat: scope.chat.clone(),
        project: scope.project.clone(),
        ..Default::default()
    }
}

/// What runs in it, or else its folder. Two that would be called the same are numbered.
fn titles(terminals: &[MachineTerminal]) -> Vec<SharedString> {
    let plain = |t: &MachineTerminal| {
        let folder = t.folder.trim_end_matches(['/', '\\']);
        let last = folder.rsplit(['/', '\\']).next().unwrap_or_default();
        let name = match (t.is_busy, t.folder.as_str(), last) {
            (true, ..) | (_, "", _) => t.name.as_str(),
            (_, "~", _) => "Home",
            (_, whole, "") => whole,
            (_, _, last) => last,
        };
        crate::command_text::line(name, 60)
    };
    let mut seen: HashMap<String, usize> = HashMap::new();
    let number = |title: String| {
        let count = seen.entry(title.clone()).or_default();
        *count += 1;
        match *count {
            1 => title.into(),
            n => format!("{title} {n}").into(),
        }
    };
    terminals.iter().map(plain).map(number).collect()
}

/// Who uses it, and how large it is.
#[derive(Default)]
struct Hold {
    /// This window does: what it says counts, and its size is the terminal's.
    is_here: bool,
    /// What there is room for.
    room: Option<(u16, u16)>,
    /// What its machine heard last.
    said: Option<(u16, u16)>,
}

impl Hold {
    /// What is still to be said of the size, once this window uses it.
    fn news(&mut self) -> Option<(u16, u16)> {
        let room = self.room.filter(|_| self.is_here)?;
        (self.said.replace(room) != Some(room)).then_some(room)
    }

    /// The person works in it here. (Said even if it had that size before: it is what brings it here.)
    fn takes(&mut self, room: Option<(u16, u16)>) -> Option<(u16, u16)> {
        self.room = room.or(self.room);
        self.said = self.room;
        self.room
    }
}

/// What came of one that is on the screen.
enum Came {
    Ended { at_once: bool },
    Over(TerminalOver),
}

/// One terminal of another machine, on the screen.
pub(crate) struct ScreenThere {
    store: Entity<AppStore>,
    view: Entity<TerminalView>,
    look: TerminalLook,
    /// `None`: nobody has said how large it is, or it is over.
    sub: Option<u64>,
    hold: Hold,
    began: Option<Instant>,
    is_over: bool,
    /// Its size is said when this is through.
    settles: Option<Task<()>>,
    _subs: Vec<Subscription>,
}

impl gpui_kit::EventEmitter<Came> for ScreenThere {}

impl ScreenThere {
    fn new(
        store: Entity<AppStore>,
        look: TerminalLook,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mono = Palette::of(cx).mono;
        let view = cx.new(|cx| {
            let mut view = TerminalView::new(window, cx);
            view.set_ink(Some(INK), cx);
            view.set_font(mono, px(TYPE), cx);
            view.stands_alone();
            view
        });
        let focus = view.focus_handle(cx);
        let subs = vec![
            cx.subscribe(&view, |this, _, event, cx| this.on_view(event, cx)),
            cx.on_focus(&focus, window, |this, _, cx| this.use_here(cx)),
        ];
        let let_go = store.clone();
        cx.on_release(move |this, cx| {
            if let Some(sub) = this.sub {
                let_go.update(cx, |s, _| s.looks_away(sub));
            }
        })
        .detach();
        Self {
            store,
            view,
            look,
            sub: None,
            hold: Hold::default(),
            began: None,
            is_over: false,
            settles: None,
            _subs: subs,
        }
    }

    fn on_view(&mut self, event: &TerminalEvent, cx: &mut Context<Self>) {
        match event {
            TerminalEvent::Input(bytes) => {
                self.use_here(cx);
                let data = bytes.clone().into();
                self.act(Act::Type { data }, cx);
            }
            // Only one of the devices that show it answers a program's questions: the one it is used on.
            TerminalEvent::Answer(bytes) if self.hold.is_here => {
                let data = bytes.clone().into();
                self.act(Act::Answer { data }, cx);
            }
            TerminalEvent::Resize { cols, rows, .. } => {
                self.hold.room = Some((*cols, *rows));
                if self.sub.is_none() {
                    return self.look(cx);
                }
                self.settles = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(PULLING).await;
                    _ = this.update(cx, |this, cx| this.say_size(cx));
                }));
            }
            TerminalEvent::OpenUrl(url)
                if ["http://", "https://"].iter().any(|w| url.starts_with(w)) =>
            {
                crate::file_links::open_outside(url, cx);
            }
            // (A program there puts nothing on the clipboard here.)
            _ => {}
        }
    }

    /// It is asked for, as large as there is room.
    fn look(&mut self, cx: &mut Context<Self>) {
        let Some((cols, rows)) = self.hold.room.filter(|_| !self.is_over) else {
            return;
        };
        (self.look.cols, self.look.rows) = (cols, rows);
        self.hold.said = Some((cols, rows));
        let screen = cx.weak_entity();
        let look = self.look.clone();
        self.sub = (self.store).update(cx, |s, _| s.looks_at_terminal(look, screen));
        // (Whether it came to be or not, that id isn't for another one.)
        self.began.get_or_insert_with(Instant::now);
    }

    /// The line to the engine is new.
    pub(super) fn looks_again(&mut self, cx: &mut Context<Self>) {
        // (What the person pressed is no coming back while nobody has heard it.)
        self.look.is_back |= self.sub.is_some();
        self.asks_anew(cx);
    }

    fn asks_anew(&mut self, cx: &mut Context<Self>) {
        self.sub = None;
        self.hold.is_here = false;
        self.look(cx);
    }

    fn say_size(&mut self, cx: &mut Context<Self>) {
        if self.view.read(cx).follows_size() {
            return;
        }
        if let Some((cols, rows)) = self.hold.news() {
            self.act(Act::Size { cols, rows }, cx);
        }
    }

    /// The person works in it here.
    fn use_here(&mut self, cx: &mut Context<Self>) {
        if self.sub.is_none() || self.hold.is_here && !self.view.read(cx).follows_size() {
            return;
        }
        let room = self.view.update(cx, |view, cx| view.take_size(cx));
        if let Some((cols, rows)) = self.hold.takes(room) {
            self.act(Act::Size { cols, rows }, cx);
        }
    }

    fn act(&self, act: Act, cx: &mut Context<Self>) {
        if self.sub.is_none() {
            return;
        }
        let view = self.look.view.clone();
        let body = Request::TerminalThere { view, act };
        // (What doesn't arrive is told by the terminal itself.)
        (self.store).update(cx, |s, cx| s.request_result(body, cx, |_, _, _| {}));
    }

    pub(super) fn hears(&mut self, told: Vec<TerminalTold>, cx: &mut Context<Self>) {
        for told in told {
            if matches!(told, TerminalTold::Reset | TerminalTold::Bytes { .. }) {
                // It is there. Whenever it is asked for again, it isn't made anew.
                self.look.is_known = true;
            }
            match told {
                TerminalTold::Reset => self.view.update(cx, |v, cx| v.reset(cx)),
                TerminalTold::Bytes { data, is_old } => {
                    self.view.update(cx, |v, cx| match is_old {
                        true => v.feed_old(&data.0, cx),
                        false => v.feed(&data.0, cx),
                    });
                    if self.view.read(cx).waiting() > MOST_WAITING {
                        return self.skips(cx);
                    }
                }
                TerminalTold::Size { cols, rows } => {
                    self.hold.said = Some((cols, rows));
                    (self.view).update(cx, |v, cx| v.follow_size(cols, rows, cx));
                }
                TerminalTold::InUse { is } => {
                    self.hold.is_here = is;
                    if is {
                        // (Lines break as they do here again.)
                        let room = self.view.update(cx, |v, cx| v.take_size(cx));
                        self.hold.room = room.or(self.hold.room);
                        self.say_size(cx);
                    }
                }
                TerminalTold::Ended { .. } => {
                    self.over(cx);
                    let at_once = self.began.is_some_and(|began| began.elapsed() < AT_ONCE);
                    cx.emit(Came::Ended { at_once });
                }
                TerminalTold::Over { why } => {
                    self.over(cx);
                    cx.emit(Came::Over(why));
                }
            }
        }
    }

    /// More comes than can be shown. It goes on with what was written last, asked for anew.
    fn skips(&mut self, cx: &mut Context<Self>) {
        self.view.update(cx, |view, cx| view.reset(cx));
        if let Some(sub) = self.sub.take() {
            self.store.update(cx, |s, _| s.looks_away(sub));
        }
        self.look.view = uuid::Uuid::new_v4().to_string();
        // (From whoever uses it, it takes nothing by that.)
        self.look.is_back = !self.hold.is_here;
        self.asks_anew(cx);
    }

    fn over(&mut self, cx: &mut Context<Self>) {
        self.is_over = true;
        self.hold.is_here = false;
        if let Some(sub) = self.sub.take() {
            self.store.update(cx, |s, _| s.looks_away(sub));
        }
    }
}

impl AppStore {
    /// A terminal of another machine's comes on a screen of this window. `None`: the engine isn't there; it is asked for again when it is.
    fn looks_at_terminal(
        &mut self,
        look: TerminalLook,
        screen: gpui_kit::WeakEntity<ScreenThere>,
    ) -> Option<u64> {
        let client = self.client();
        let screens = &mut self.other_machines.screens;
        #[cfg(all(test, feature = "test-support"))]
        if self.stand_in.is_some() {
            let sub = stand_in::FIRST + screens.looks.len() as u64;
            screens.looks.push(look);
            screens.by_sub.insert(sub, screen);
            return Some(sub);
        }
        let Some(client) = client else {
            screens.waiting.push(screen);
            return None;
        };
        let sub = client.subscribe(Topic::TerminalThere(look));
        screens.by_sub.insert(sub, screen);
        Some(sub)
    }

    fn looks_away(&mut self, sub: u64) {
        if self.other_machines.screens.by_sub.remove(&sub).is_some()
            && let Some(client) = self.client()
        {
            client.unsubscribe(sub);
        }
    }

    /// (While the store is being updated: a screen reads it, so that waits for the next tick. What is told stays in its order.)
    pub(super) fn terminal_told(
        &mut self,
        sub: u64,
        told: Vec<TerminalTold>,
        cx: &mut Context<Self>,
    ) {
        if let Some(screen) = self.other_machines.screens.by_sub.get(&sub).cloned() {
            cx.defer(move |cx| {
                _ = screen.update(cx, |screen, cx| {
                    if screen.sub == Some(sub) {
                        screen.hears(told, cx);
                    }
                });
            });
        }
    }

    pub(crate) fn look_at_terminals_again(&mut self, cx: &mut Context<Self>) {
        let screens = std::mem::take(&mut self.other_machines.screens);
        for screen in screens.by_sub.into_values().chain(screens.waiting) {
            cx.defer(move |cx| _ = screen.update(cx, |screen, cx| screen.looks_again(cx)));
        }
    }
}

/// The terminals of other machines that are on a screen of this window.
#[derive(Default)]
pub(super) struct Screens {
    by_sub: HashMap<u64, gpui_kit::WeakEntity<ScreenThere>>,
    waiting: Vec<gpui_kit::WeakEntity<ScreenThere>>,
    /// All that were asked for.
    #[cfg(all(test, feature = "test-support"))]
    looks: Vec<TerminalLook>,
}

/// Why there is no terminal to show.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Obstacle {
    /// Whoever sits here shows first that this computer is theirs.
    Locked,
    /// The line isn't there yet, or not again.
    Connecting,
    /// What is wrong, in words.
    Away(String),
    /// The person at that machine has to say yes first.
    Asks { is_asked: bool, said_no: bool },
}

fn obstacle(machine: Option<&Machine>, is_locked: bool, now_ms: i64) -> Option<Obstacle> {
    if is_locked {
        return Some(Obstacle::Locked);
    }
    let Some(machine) = machine else {
        return Some(Obstacle::Away(String::new()));
    };
    let name = &machine.name;
    match &machine.state {
        MachineState::On => {}
        MachineState::Connecting { .. } => return Some(Obstacle::Connecting),
        MachineState::Off | MachineState::Waits { .. } => {
            return Some(Obstacle::Away(format!("{name} isn\u{2019}t connected.")));
        }
        MachineState::Trouble { why } => {
            let title = said::trouble(machine, *why, now_ms).title;
            return Some(Obstacle::Away(format!("{title}.")));
        }
    }
    let Some(terminals) = &machine.terminals else {
        return Some(Obstacle::Connecting);
    };
    if !terminals.is_offered {
        return Some(Obstacle::Away(format!("{name} has no terminal to offer.")));
    }
    (!terminals.is_allowed).then_some(Obstacle::Asks {
        is_asked: terminals.is_asking,
        said_no: terminals.said_no,
    })
}

/// There is something to press for its terminals.
pub(super) fn is_offered(machine: &Machine) -> bool {
    machine.is_on() && machine.terminals.as_ref().is_some_and(|t| t.is_offered)
}

/// What the strip tells whatever it stands in.
pub(super) enum Strip {
    /// The last one was closed or ended.
    Empty,
    /// × was pressed.
    Closes,
}

/// What comes by itself once nothing is in the way: only what the person asked for a moment ago.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
struct Wants {
    /// A new one, if there is none.
    new: bool,
    /// The question on the other machine.
    asks: bool,
}

pub(super) struct TerminalsThere {
    store: Entity<AppStore>,
    /// It has the keys while there is no terminal that could take them: what is typed then goes nowhere, least of all into a message.
    focus: gpui_kit::FocusHandle,
    /// It, or one of its terminals, had them when it was drawn last.
    had_keys: bool,
    wants_keys: bool,
    scope: Option<Scope>,
    /// The page is away, and nothing is taken up meanwhile.
    is_active: bool,
    tabs: Tabs,
    screens: HashMap<String, (Entity<ScreenThere>, Subscription)>,
    /// What was in the way when it was looked at last.
    obstacle: Option<Obstacle>,
    /// The machine whose terminals whoever sits here may see.
    unlocked: Option<String>,
    /// The question for that is on this screen. It counts for this turn only.
    unlocking: Option<u64>,
    turn: u64,
    is_asking: bool,
    wants: Wants,
    _subs: Vec<Subscription>,
}

impl gpui_kit::EventEmitter<Strip> for TerminalsThere {}

impl TerminalsThere {
    pub fn new(store: Entity<AppStore>, cx: &mut Context<Self>) -> Self {
        let seat = owner::seat(cx);
        let subs = vec![
            cx.observe(&store, |_, _, cx| cx.notify()),
            cx.subscribe(&seat, |this, _, _: &owner::Left, cx| this.lock(cx)),
        ];
        Self {
            store,
            focus: cx.focus_handle(),
            had_keys: false,
            wants_keys: false,
            scope: None,
            is_active: false,
            tabs: Tabs::default(),
            screens: HashMap::new(),
            obstacle: None,
            unlocked: None,
            unlocking: None,
            turn: 0,
            is_asking: false,
            wants: Wants::default(),
            _subs: subs,
        }
    }

    pub fn is_active(&self) -> bool {
        self.is_active
    }

    /// What is under it, or on it.
    pub fn show(&mut self, to: Scope, cx: &mut Context<Self>) {
        self.is_active = true;
        let from = self.scope.replace(to.clone());
        if from.as_ref() == Some(&to) {
            return;
        }
        if let Some(from) = from {
            if from.machine != to.machine {
                self.screens.clear();
                self.lock(cx);
            }
            if from.page() != to.page() {
                self.wants = Wants::default();
            }
            self.tabs.turn(&from, &to);
        }
        cx.notify();
    }

    /// The page is away: its terminals go on, and another machine's are asked for anew when it is back.
    pub fn leave(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.is_active) {
            self.lock(cx);
        }
    }

    /// Nobody may be sitting here any more, or something else is shown. Nothing opens by itself afterwards.
    fn lock(&mut self, cx: &mut Context<Self>) {
        self.screens.clear();
        self.unlocked = None;
        self.unlocking = None;
        self.turn += 1;
        self.is_asking = false;
        self.wants = Wants::default();
        self.wants_keys = false;
        // One that was made is listed by its machine. One that wasn't isn't made when somebody comes back.
        self.tabs.pending.clear();
        self.tabs.kept.clear();
        cx.notify();
    }

    /// The person wants a terminal: the one that is there, or a new one. What is needed before is asked for.
    pub fn come_up(&mut self, cx: &mut Context<Self>) {
        self.wants = Wants {
            new: true,
            asks: true,
        };
        // (Only what was drawn can have them.)
        self.wants_keys = true;
        if self.is_locked(cx) {
            self.unlock(cx);
        }
        cx.notify();
    }

    fn is_locked(&self, cx: &mut Context<Self>) -> bool {
        let Some(scope) = &self.scope else {
            return true;
        };
        if self.unlocked.as_ref() == Some(&scope.machine) || !owner::can_ask(cx) {
            return false;
        }
        let home = self.store.read(cx).paths().home.clone();
        owner::terminals(&home, cx).asks
    }

    fn machine<'a>(&self, cx: &'a App) -> Option<&'a Machine> {
        let machine = &self.scope.as_ref()?.machine;
        self.store.read(cx).other_machines.get(machine)
    }

    fn there<'a>(&self, cx: &'a App) -> &'a [MachineTerminal] {
        let machine = self.machine(cx);
        (machine.and_then(|m| m.terminals.as_ref())).map_or(&[], |t| &t.all)
    }

    fn shown(&self, cx: &App) -> Vec<MachineTerminal> {
        let Some(scope) = &self.scope else {
            return Vec::new();
        };
        let live: Vec<_> = (self.screens.iter())
            .filter(|(_, (screen, _))| !screen.read(cx).is_over)
            .map(|(id, _)| id.clone())
            .collect();
        let live = if self.obstacle.is_none() { &*live } else { &[] };
        self.tabs.shown(scope, self.there(cx), live)
    }

    /// Before it is drawn: its machine's list, the line to it, what it may.
    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<MachineTerminal> {
        let Some(scope) = self.scope.clone().filter(|_| self.is_active) else {
            return Vec::new();
        };
        let is_locked = self.is_locked(cx);
        let now = obstacle(self.machine(cx), is_locked, now_ms());
        if now != self.obstacle {
            // A question that was answered, or one that starts over.
            if let Some(Obstacle::Asks { is_asked: true, .. }) = now {
                self.is_asking = false;
            }
            self.obstacle = now;
        }
        match self.obstacle {
            Some(Obstacle::Asks {
                is_asked: false,
                said_no: false,
            }) if self.wants.asks => {
                self.ask(cx);
            }
            // From now on only the person asks again.
            None | Some(Obstacle::Asks { said_no: true, .. }) => self.wants.asks = false,
            _ => {}
        }
        if self.obstacle.is_some() {
            // While the line is gone they wait, with all that is in them. A yes that was taken back leaves none.
            if matches!(self.obstacle, Some(Obstacle::Asks { .. })) {
                self.screens.clear();
            }
            return self.shown(cx);
        }
        let on_screen: Vec<_> = self.screens.keys().cloned().collect();
        let there = self.there(cx).to_vec();
        self.tabs.hears(&there, &on_screen);
        let mut shown = self.shown(cx);
        self.screens
            .retain(|id, _| shown.iter().any(|t| t.id == *id));
        if std::mem::take(&mut self.wants.new) && shown.is_empty() {
            self.open_new();
            shown = self.shown(cx);
        }
        self.tabs.settle(&scope, &shown);
        if let Some(id) = (self.tabs.selected.clone()).filter(|id| !self.screens.contains_key(id)) {
            self.look_at(id, &scope, window, cx);
        }
        shown
    }

    /// Unless the person went on to something else, the keys are where the terminal is.
    fn hand_on_keys(
        &mut self,
        front: Option<&Entity<TerminalView>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // (What had them is gone.)
        let is_lost = self.is_active && self.had_keys && window.focused(cx).is_none();
        // (What isn't drawn can't keep them.)
        let is_covered = front.is_none() && self.has_keys(window, cx);
        let is_wanted = std::mem::take(&mut self.wants_keys);
        if is_lost || is_covered || is_wanted || self.focus.is_focused(window) {
            let to = front.map_or_else(|| self.focus.clone(), |view| view.focus_handle(cx));
            to.focus(window, cx);
        }
        self.had_keys = self.has_keys(window, cx);
    }

    fn look_at(&mut self, id: String, scope: &Scope, window: &mut Window, cx: &mut Context<Self>) {
        let new = self.tabs.pending.iter().find(|t| t.id == id);
        let look = TerminalLook {
            machine: scope.machine.clone(),
            view: uuid::Uuid::new_v4().to_string(),
            terminal: id.clone(),
            chat: new.and_then(|t| t.chat.clone()),
            project: new.and_then(|t| t.project.clone()),
            is_known: new.is_none(),
            is_back: false,
            cols: 0,
            rows: 0,
        };
        let store = self.store.clone();
        let screen = cx.new(|cx| ScreenThere::new(store, look, window, cx));
        let of = id.clone();
        let sub = cx.subscribe(&screen, move |this, _, came: &Came, cx| {
            this.came(&of, came, cx)
        });
        self.screens.insert(id, (screen, sub));
    }

    fn open_new(&mut self) {
        let Some(scope) = &self.scope else { return };
        // (Pressed twice, one.)
        if (self.tabs.pending.iter()).any(|t| !self.screens.contains_key(&t.id)) {
            return;
        }
        let id = uuid::Uuid::new_v4().to_string().to_uppercase();
        self.tabs.pending.push(new_one(id.clone(), scope));
        self.tabs.select(scope, Some(id));
    }

    fn select(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(scope) = &self.scope {
            self.tabs.select(scope, Some(id.to_owned()));
            self.focus.focus(window, cx);
            cx.notify();
        }
    }

    fn came(&mut self, id: &str, came: &Came, cx: &mut Context<Self>) {
        match came {
            Came::Ended { at_once: true } if !self.tabs.closing.contains(id) => {
                if let Some(scope) = &self.scope {
                    self.tabs.keep(scope, id);
                }
                return cx.notify();
            }
            Came::Ended { .. } | Came::Over(TerminalOver::Gone) => {}
            Came::Over(why) => {
                let words = match why {
                    TerminalOver::TooMany => {
                        "No more terminals can be open there. Close one first."
                    }
                    _ => "That terminal didn\u{2019}t open. Try again.",
                };
                self.store.update(cx, |s, cx| s.fail(words, cx));
            }
        }
        self.gone(id, cx);
    }

    fn gone(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(scope) = self.scope.clone() else {
            return;
        };
        let shown = self.shown(cx);
        let there = self.there(cx).to_vec();
        self.tabs.gone(&scope, id, &there, &shown);
        self.screens.remove(id);
        self.wants.new = false;
        if shown.iter().any(|t| t.id == id) && shown.len() == 1 {
            cx.emit(Strip::Empty);
        }
        cx.notify();
    }

    /// The person closed a tab: what runs in it ends, after a question where something does.
    fn close(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_locked(cx) {
            return;
        }
        let Some(terminal) = self.shown(cx).into_iter().find(|t| t.id == id) else {
            return;
        };
        if !terminal.is_busy {
            return self.end(id, cx);
        }
        let name = crate::command_text::line(&terminal.name, 60);
        let (this, id) = (cx.weak_entity(), id.to_owned());
        dialogs::ask(
            format!("End {name}?"),
            "It is running in this terminal.".into(),
            "End",
            window,
            cx,
            move |cx| _ = this.update(cx, |this, cx| this.end(&id, cx)),
        );
    }

    /// Whether the keys are in one: that is what ⌘W closes.
    pub fn close_front(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(id) = self
            .tabs
            .selected
            .clone()
            .filter(|_| self.has_keys(window, cx))
        else {
            return false;
        };
        self.close(&id, window, cx);
        true
    }

    pub fn has_keys(&self, window: &Window, cx: &App) -> bool {
        self.focus.is_focused(window)
            || (self.screens.values())
                .any(|(screen, _)| screen.read(cx).view.focus_handle(cx).is_focused(window))
    }

    fn end(&mut self, id: &str, cx: &mut Context<Self>) {
        // (Since the question came up, too.)
        if self.is_locked(cx) {
            return;
        }
        let Some(scope) = &self.scope else { return };
        let was_over = (self.screens.get(id)).is_some_and(|(screen, _)| screen.read(cx).is_over);
        if !was_over {
            // The engine keeps that word until the machine heard it, also when the line is gone now.
            let act = MachineAct::CloseTerminal {
                terminal: id.to_owned(),
            };
            let machine = scope.machine.clone();
            self.store.update(cx, |s, cx| s.do_there(&machine, act, cx));
        }
        self.gone(id, cx);
    }

    // What stands in the way

    fn unlock(&mut self, cx: &mut Context<Self>) {
        if self.unlocking.is_some() {
            return;
        }
        let Some(machine) = self.machine(cx) else {
            return;
        };
        let (id, reason) = (machine.id.clone(), {
            let name = crate::command_text::line(&machine.name, 60);
            format!("open {name} here")
        });
        self.turn += 1;
        let turn = self.turn;
        self.unlocking = Some(turn);
        let is_here = owner::is_here(&reason, cx);
        cx.spawn(async move |this, cx| {
            let answer = is_here.await;
            _ = this.update(cx, |this, cx| {
                // Another page, or nobody, is there by now: that yes was for something else.
                if this.unlocking != Some(turn) {
                    return;
                }
                this.unlocking = None;
                if answer == owner::Answer::Yes {
                    this.unlocked = Some(id);
                } else {
                    this.wants = Wants::default();
                }
                if let owner::Answer::CantAsk(why) = answer {
                    this.store.update(cx, |s, cx| s.fail(why.words(), cx));
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn ask(&mut self, cx: &mut Context<Self>) {
        self.wants.asks = false;
        let Some(scope) = self.scope.as_ref().filter(|_| !self.is_asking) else {
            return;
        };
        self.is_asking = true;
        let (machine, act) = (scope.machine.clone(), MachineAct::AskTerminal);
        let turn = self.turn;
        let body = Request::Machine { machine, act };
        // (It is asked while it is drawn, or the store has just changed.)
        let (this, store) = (cx.weak_entity(), self.store.clone());
        cx.defer(move |cx| {
            _ = this.update(cx, |_, cx| {
                request_in(&store, body, cx, move |this, result, cx| {
                    if this.turn == turn {
                        this.is_asking = false;
                    }
                    if let Err(why) = result {
                        this.store.update(cx, |s, cx| s.fail(why.message, cx));
                    }
                    cx.notify();
                });
            });
        });
        cx.notify();
    }

    fn pressed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.obstacle {
            Some(Obstacle::Locked) => self.unlock(cx),
            Some(Obstacle::Asks { .. }) => self.ask(cx),
            Some(_) => {}
            None => {
                self.focus.focus(window, cx);
                self.open_new();
                cx.notify();
            }
        }
    }

    /// What stands in the middle: words, whether something is on its way, and what can be pressed.
    fn words(&self, is_empty: bool, cx: &App) -> (String, bool, Option<SharedString>) {
        let name = self.machine(cx).map_or("", |m| m.name.as_str());
        match &self.obstacle {
            Some(Obstacle::Locked) => {
                let button = self.unlocking.is_none().then(|| "Unlock".into());
                (String::new(), false, button)
            }
            Some(Obstacle::Connecting) => (format!("Connecting to {name}\u{2026}"), true, None),
            Some(Obstacle::Away(words)) => (words.clone(), false, None),
            Some(Obstacle::Asks { is_asked, .. }) if *is_asked || self.is_asking => {
                (format!("Allow it on {name}."), true, None)
            }
            Some(Obstacle::Asks { said_no: true, .. }) => {
                let words = format!("It wasn\u{2019}t allowed on {name}.");
                (words, false, Some("Ask Again".into()))
            }
            Some(Obstacle::Asks { .. }) => {
                (String::new(), false, Some(format!("Ask {name}").into()))
            }
            None => (
                String::new(),
                false,
                is_empty.then(|| "New Terminal".into()),
            ),
        }
    }

    fn tab(
        &self,
        terminal: &MachineTerminal,
        title: SharedString,
        cx: &Context<Self>,
    ) -> AnyElement {
        let is_front = self.tabs.selected.as_ref() == Some(&terminal.id);
        let group = SharedString::from(format!("terminal-tab-{}", terminal.id));
        let folder = crate::command_text::line(&terminal.folder, 200);
        let name = crate::command_text::line(&terminal.name, 60);
        let tip = match folder.is_empty() {
            true => name,
            false => format!("{name} \u{00B7} {folder}"),
        };
        let ink = gpui_kit::rgb(if is_front { INK.ink } else { QUIET });
        let (pressed, closed, middle) = (
            terminal.id.clone(),
            terminal.id.clone(),
            terminal.id.clone(),
        );
        let close = div()
            .id(SharedString::from(format!(
                "terminal-close-{}",
                terminal.id
            )))
            .flex_none()
            .size(px(18.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(5.))
            .cursor_pointer()
            .hover(|d| d.bg(gpui_kit::rgb(INK.picked)))
            .says(format!("Close {title}"))
            .child(Icon::new(IconName::X).size(px(12.)))
            .claims_press()
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.close(&closed, window, cx);
            }));
        #[cfg(all(test, feature = "test-support"))]
        let close = {
            let title = title.clone();
            close.debug_selector(move || format!("close terminal {title}"))
        };
        let tab = h_flex()
            .id(group.clone())
            .group(group.clone())
            .h(px(TAB))
            .min_w(px(TAB_LEAST))
            .max_w(px(TAB_MOST))
            .flex_shrink(1.)
            .pl(px(9.))
            .pr(px(6.))
            .gap(px(6.))
            .items_center()
            .rounded(px(8.))
            .overflow_hidden()
            .cursor_pointer()
            .text_color(ink)
            .when(is_front, |d| d.bg(gpui_kit::rgb(RAISED)))
            .when(!is_front, |d| d.hover(|d| d.bg(gpui_kit::rgb(0x25231F))))
            .says(title.clone())
            .picked(is_front)
            .child(ink::mark(&aere_ink::TERMINAL, ink.into()))
            .child(div().min_w_0().truncate().child(title.clone()))
            .child(match is_front {
                true => close.into_any_element(),
                false => crate::reader::under_pointer(div().flex_none(), group)
                    .child(close)
                    .into_any_element(),
            })
            .tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
            })
            .claims_press()
            .on_mouse_up(
                MouseButton::Middle,
                cx.listener(move |this, _, window, cx| this.close(&middle, window, cx)),
            )
            .on_click(cx.listener(move |this, _, window, cx| this.select(&pressed, window, cx)));
        #[cfg(all(test, feature = "test-support"))]
        let tab = tab.debug_selector(move || format!("terminal {title}"));
        tab.into_any_element()
    }

    fn strip(&self, shown: &[MachineTerminal], cx: &Context<Self>) -> AnyElement {
        let is_clear = self.obstacle.is_none();
        let has_close = self.scope.as_ref().is_some_and(|s| s.page.is_some());
        let glyph = |id: &'static str, says: &'static str| {
            div()
                .id(id)
                .flex_none()
                .size(px(28.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(7.))
                .cursor_pointer()
                .hover(|d| d.bg(gpui_kit::rgb(RAISED)))
                .says(says)
                .claims_press()
                .tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(says).build(window, cx)
                })
        };
        let quiet = gpui_kit::rgb(QUIET);
        let plus = glyph("terminal-new", "New terminal")
            .child(ink::mark(&aere_ink::PLUS, quiet.into()))
            .on_click(cx.listener(|this, _, window, cx| this.pressed(window, cx)));
        let close = glyph("terminals-close", "Close Terminal")
            .child(Icon::new(IconName::X).size(px(14.)))
            .on_click(cx.listener(|_, _, _, cx| cx.emit(Strip::Closes)));
        #[cfg(all(test, feature = "test-support"))]
        let (plus, close) = (
            plus.debug_selector(|| "new terminal there".into()),
            close.debug_selector(|| "close terminals there".into()),
        );
        let tabs = is_clear.then(|| {
            let titles = titles(shown);
            let tabs = shown.iter().zip(titles);
            tabs.map(|(terminal, title)| self.tab(terminal, title, cx))
                .collect::<Vec<_>>()
        });
        h_flex()
            .flex_none()
            .w_full()
            .h(px(BAR))
            .px(px(8.))
            .gap(px(4.))
            .items_center()
            .text_size(side_rows::words(12.5))
            .text_color(quiet)
            .children(tabs.into_iter().flatten())
            .when(is_clear, |d| d.child(plus))
            .child(div().flex_1())
            .when(has_close, |d| d.child(close))
            .into_any_element()
    }
}

impl Render for TerminalsThere {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shown = self.follow(window, cx);
        let front = (self.tabs.selected.as_ref())
            .filter(|_| self.obstacle.is_none())
            .and_then(|id| self.screens.get(id))
            .map(|(screen, _)| screen.read(cx).view.clone());
        self.hand_on_keys(front.as_ref(), window, cx);
        let (words, is_working, button) = self.words(shown.is_empty(), cx);
        let middle = (self.is_active && front.is_none()).then(|| {
            v_flex()
                .size_full()
                .px(px(24.))
                .pb(px(20.))
                .gap(px(14.))
                .items_center()
                .justify_center()
                .text_center()
                .text_size(side_rows::words(13.5))
                .text_color(gpui_kit::rgb(QUIET))
                .when(is_working, |d| {
                    d.child(crate::spinner::Spinner::new().color(gpui_kit::rgb(QUIET).into()))
                })
                .when(!words.is_empty(), |d| {
                    d.child(crate::reader::line("terminals-words", words.clone()))
                })
                .children(button.map(|title| {
                    let button =
                        buttons::main("terminals-button")
                            .label(title)
                            .on_click(cx.listener(|this, _, window, cx| {
                                if matches!(this.obstacle, Some(Obstacle::Asks { .. })) {
                                    this.wants.new = true;
                                    this.focus.focus(window, cx);
                                }
                                this.pressed(window, cx);
                            }));
                    #[cfg(all(test, feature = "test-support"))]
                    let button = button.debug_selector(|| "terminals button".into());
                    button
                }))
        });
        v_flex()
            .id("terminals-there")
            .track_focus(&self.focus)
            .size_full()
            .bg(gpui_kit::rgb(INK.paper))
            .holds("Terminal")
            .child(self.strip(&shown, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .px(px(6.))
                    .pb(px(4.))
                    .children(front)
                    .children(middle),
            )
    }
}

/// Ghostty's place in this file's tests: it shows nothing and keeps what it was given. Its own tests are in `loft-terminal`.
#[cfg(all(test, feature = "test-support"))]
pub(in crate::workspace) mod stand_in {
    use super::*;
    use gpui_kit::FocusHandle;

    pub const FIRST: u64 = 5_000;
    /// What there is room for.
    pub const ROOM: (u16, u16) = (100, 30);

    pub struct TerminalView {
        focus: FocusHandle,
        /// In the order it came. Old output stands in brackets.
        pub shown: String,
        follows: Option<(u16, u16)>,
        has_said: bool,
        pub waiting: usize,
    }

    impl gpui_kit::EventEmitter<TerminalEvent> for TerminalView {}

    impl gpui_kit::Focusable for TerminalView {
        fn focus_handle(&self, _: &App) -> FocusHandle {
            self.focus.clone()
        }
    }

    impl TerminalView {
        pub fn waiting(&self) -> usize {
            self.waiting
        }
        pub fn new(_: &mut Window, cx: &mut Context<Self>) -> Self {
            Self {
                focus: cx.focus_handle(),
                shown: String::new(),
                follows: None,
                has_said: false,
                waiting: 0,
            }
        }
        pub fn set_ink(&mut self, _: Option<Ink>, _: &mut Context<Self>) {}
        pub fn set_font(&mut self, _: SharedString, _: gpui_kit::Pixels, _: &mut Context<Self>) {}
        pub fn stands_alone(&mut self) {}
        pub fn reset(&mut self, _: &mut Context<Self>) {
            self.shown.clear();
            self.waiting = 0;
        }
        pub fn feed(&mut self, bytes: &[u8], _: &mut Context<Self>) {
            self.shown += &String::from_utf8_lossy(bytes);
        }
        pub fn feed_old(&mut self, bytes: &[u8], _: &mut Context<Self>) {
            self.shown += &format!("[{}]", String::from_utf8_lossy(bytes));
        }
        pub fn follow_size(&mut self, cols: u16, rows: u16, _: &mut Context<Self>) {
            self.follows = Some((cols, rows));
        }
        pub fn follows_size(&self) -> bool {
            self.follows.is_some()
        }
        pub fn take_size(&mut self, _: &mut Context<Self>) -> Option<(u16, u16)> {
            self.follows = None;
            Some(ROOM)
        }
    }

    impl Render for TerminalView {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            if !std::mem::replace(&mut self.has_said, true) {
                let (cols, rows) = ROOM;
                let view = cx.weak_entity();
                cx.defer(move |cx| {
                    _ = view.update(cx, |_, cx| {
                        cx.emit(TerminalEvent::Resize {
                            cols,
                            rows,
                            pixel_width: 0,
                            pixel_height: 0,
                        })
                    });
                });
            }
            div()
                .size_full()
                .track_focus(&self.focus)
                .on_key_down(cx.listener(|_, event: &gpui_kit::KeyDownEvent, _, cx| {
                    let key = event.keystroke.key.clone();
                    if !event.keystroke.modifiers.modified() {
                        cx.stop_propagation();
                        cx.emit(TerminalEvent::Input(key.into_bytes()));
                    }
                }))
        }
    }

    impl AppStore {
        /// What was asked for since this was asked last, and under which number each is told of.
        pub(crate) fn looks_there(&self) -> Vec<(u64, TerminalLook)> {
            (FIRST..)
                .zip(self.other_machines.screens.looks.iter().cloned())
                .collect()
        }

        /// Whether a screen still wants to hear of it.
        pub(crate) fn is_looked_at(&self, sub: u64) -> bool {
            self.other_machines.screens.by_sub.contains_key(&sub)
        }

        pub(crate) fn hears_terminal(
            &mut self,
            sub_id: u64,
            told: Vec<TerminalTold>,
            cx: &mut Context<Self>,
        ) {
            let event = ClientEvent::TerminalThere { sub_id, told };
            assert!(self.on_other_machines(event, cx).is_none());
        }
    }

    impl WorkspaceView {
        /// What the terminal in front shows.
        pub(crate) fn front_there(&self, cx: &App) -> Option<Entity<TerminalView>> {
            let page = self.there.page.as_ref()?.read(cx);
            let there = page.terminals.read(cx);
            let (screen, _) = there.screens.get(there.tabs.selected.as_ref()?)?;
            Some(screen.read(cx).view.clone())
        }
    }
}
#[cfg(all(test, feature = "test-support"))]
use stand_in::TerminalView;

#[cfg(test)]
mod tests {
    use super::super::said::tests::machine;
    use super::*;
    use loft_protocol::{MachineTerminals, MachineTrouble};

    fn terminal(id: &str, chat: &str) -> MachineTerminal {
        MachineTerminal {
            id: id.into(),
            name: "zsh".into(),
            folder: "~/app".into(),
            chat: Some(chat.into()),
            ..Default::default()
        }
    }

    fn scope(chats: &[&str]) -> Scope {
        Scope {
            machine: "mini".into(),
            page: chats.first().map(|c| (*c).to_owned()),
            chats: Some(chats.iter().map(|c| (*c).to_owned()).collect()),
            chat: chats.first().map(|c| (*c).to_owned()),
            project: None,
        }
    }

    fn ids(terminals: &[MachineTerminal]) -> Vec<&str> {
        terminals.iter().map(|t| t.id.as_str()).collect()
    }

    #[test]
    fn under_a_chat_are_its_own_and_under_a_project_all_of_its() {
        let mut of_project = terminal("c", "gone");
        of_project.project = Some("P".into());
        let there = [terminal("a", "one"), terminal("b", "two"), of_project];
        let tabs = Tabs::default();
        let shown = |scope: &Scope| {
            let shown = tabs.shown(scope, &there, &[]);
            ids(&shown).join(" ")
        };
        assert_eq!(shown(&scope(&["one"])), "a");
        let project = Scope {
            project: Some("P".into()),
            ..scope(&["two"])
        };
        assert_eq!(shown(&project), "b c");
        let all = Scope {
            page: None,
            chats: None,
            ..scope(&[])
        };
        assert_eq!(shown(&all), "a b c");
    }

    #[test]
    fn a_new_one_stands_there_until_it_is_listed() {
        let (mut tabs, scope) = (Tabs::default(), scope(&["one"]));
        let old = terminal("a", "one");
        tabs.pending.push(new_one("b".into(), &scope));
        tabs.select(&scope, Some("b".into()));
        let shown = tabs.shown(&scope, std::slice::from_ref(&old), &[]);
        assert_eq!(ids(&shown), ["a", "b"]);
        let there = [old, terminal("b", "one")];
        tabs.hears(&there, &[]);
        assert!(tabs.pending.is_empty());
        let shown = tabs.shown(&scope, &there, &[]);
        assert_eq!(ids(&shown), ["a", "b"], "once");
        tabs.settle(&scope, &shown);
        assert_eq!(tabs.selected.as_deref(), Some("b"));
    }

    #[test]
    fn after_one_that_is_over_the_next_comes_in_front() {
        let (mut tabs, scope) = (Tabs::default(), scope(&["one"]));
        let there = ["a", "b", "c"].map(|id| terminal(id, "one"));
        tabs.hears(&there, &[]);
        tabs.select(&scope, Some("b".into()));
        let shown = tabs.shown(&scope, &there, &[]);
        tabs.gone(&scope, "b", &there, &shown);
        assert_eq!(tabs.selected.as_deref(), Some("c"));
        // It isn't seen again while its machine still lists it.
        let shown = tabs.shown(&scope, &there, &["b".into()]);
        assert_eq!(ids(&shown), ["a", "c"]);
        tabs.gone(&scope, "c", &there, &shown);
        assert_eq!(
            tabs.selected.as_deref(),
            Some("a"),
            "the one before the last"
        );
        // One that isn't in front changes nothing.
        let shown = tabs.shown(&scope, &there, &[]);
        tabs.gone(&scope, "x", &there, &shown);
        assert_eq!(tabs.selected.as_deref(), Some("a"));
        tabs.gone(&scope, "a", &there, &shown);
        assert_eq!(tabs.selected, None);
        tabs.hears(&[], &[]);
        assert!(tabs.closing.is_empty(), "nothing is kept of them");
    }

    /// The list says so before the terminal itself tells how it ended.
    #[test]
    fn one_that_ends_is_seen_until_its_last_words_are_there() {
        let (mut tabs, scope) = (Tabs::default(), scope(&["one"]));
        let live = ["a".to_owned()];
        tabs.hears(&[terminal("a", "one")], &live);
        tabs.hears(&[], &live);
        assert_eq!(ids(&tabs.shown(&scope, &[], &live)), ["a"]);
        tabs.keep(&scope, "a");
        assert_eq!(ids(&tabs.shown(&scope, &[], &[])), ["a"]);
        assert_eq!(tabs.kept[0].folder, "~/app");
    }

    #[test]
    fn each_page_remembers_which_was_in_front() {
        let (mut tabs, one, two) = (Tabs::default(), scope(&["one"]), scope(&["two"]));
        tabs.select(&one, Some("a".into()));
        tabs.pending.push(new_one("p".into(), &one));
        tabs.turn(&one, &two);
        assert_eq!(tabs.selected, None);
        assert!(tabs.pending.is_empty(), "that was for the other chat");
        tabs.select(&two, Some("b".into()));
        tabs.turn(&two, &one);
        assert_eq!(tabs.selected.as_deref(), Some("a"));
        // Another machine's have nothing to do with these.
        tabs.closing.insert("a".into());
        let other = Scope {
            machine: "studio".into(),
            ..one.clone()
        };
        tabs.turn(&one, &other);
        assert!(tabs.closing.is_empty() && tabs.selected.is_none());
    }

    #[test]
    fn a_tab_says_what_runs_or_else_where() {
        let named = |name: &str, folder: &str, is_busy| MachineTerminal {
            name: name.into(),
            folder: folder.into(),
            is_busy,
            ..Default::default()
        };
        let all = [
            named("zsh", "~/code/app", false),
            named("npm", "~/code/app", true),
            named("zsh", "~/other/app/", false),
            named("zsh", "~", false),
            named("zsh", "/", false),
            named("cmd", "C:\\work\\notes", false),
            named("Terminal", "", false),
            named("evil\u{202e}\nname", "~", true),
        ];
        let titles = titles(&all);
        let expected = ["app", "npm", "app 2", "Home", "/", "notes", "Terminal"];
        assert_eq!(titles[..7], expected.map(SharedString::from));
        assert!(!titles[7].contains(['\u{202e}', '\n']), "{:?}", titles[7]);
    }

    #[test]
    fn its_size_is_said_only_where_it_is_used_and_once() {
        let mut hold = Hold {
            room: Some((80, 24)),
            said: Some((80, 24)),
            ..Hold::default()
        };
        hold.room = Some((100, 30));
        assert_eq!(hold.news(), None, "another device uses it");
        hold.is_here = true;
        assert_eq!(hold.news(), Some((100, 30)));
        assert_eq!(hold.news(), None);
        // Working in it is what brings it here, whatever was said before.
        assert_eq!(hold.takes(None), Some((100, 30)));
    }

    #[test]
    fn what_stands_in_the_way_is_said_in_order() {
        let mut mini = machine("Mac mini", MachineState::On);
        let way = |mini: &Machine, is_locked| obstacle(Some(mini), is_locked, 0);
        assert_eq!(way(&mini, true), Some(Obstacle::Locked));
        assert_eq!(
            way(&mini, false),
            Some(Obstacle::Connecting),
            "nothing is known"
        );
        mini.terminals = Some(MachineTerminals::default());
        let away = |words: &str| Some(Obstacle::Away(words.into()));
        let nothing = "Mac mini has no terminal to offer.";
        assert_eq!(way(&mini, false), away(nothing));
        assert!(!is_offered(&mini));
        mini.terminals = Some(MachineTerminals {
            is_offered: true,
            ..Default::default()
        });
        assert!(is_offered(&mini));
        let asks = Obstacle::Asks {
            is_asked: false,
            said_no: false,
        };
        assert_eq!(way(&mini, false), Some(asks));
        mini.terminals.as_mut().unwrap().is_allowed = true;
        assert_eq!(way(&mini, false), None);
        // A yes of before opens nothing while it isn't there.
        mini.state = MachineState::Trouble {
            why: MachineTrouble::Asleep,
        };
        assert_eq!(way(&mini, false), away("Mac mini is asleep or off."));
        assert!(!is_offered(&mini));
        assert!(matches!(obstacle(None, false, 0), Some(Obstacle::Away(_))));
    }
}
