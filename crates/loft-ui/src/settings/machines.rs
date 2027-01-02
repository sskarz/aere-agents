// Changed for Aere Agents: new here.
//! Settings ▸ Your machines: the person's iPhone and their other computers. Which may come in here, which are open from here, and connecting a
//! new one. A new one may ask only while this page is open (`Topic::DoorPage`), and a yes counts only for the digits that were on the screen.

use super::look::Boxes;
use super::web::{ago, qr_svg};
use crate::agent_setup::opens;
use crate::buttons::{self, Fits as _};
use crate::just_came::{self, JustCame};
use crate::owner::{self, Answer};
use crate::reader::{Says as _, press};
use crate::store::AppStore;
use crate::theme::Palette;
use crate::workspace::machines::{THIS, ask_to_remove, in_settings, is_mac, options, picture};
use crate::{ink, spinner};
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext as _, ClickEvent, Context, Entity, FontWeight, Image, ImageFormat,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString, Styled as _,
    Subscription, Window, div, img, prelude::FluentBuilder as _, px,
};
use loft_protocol::{
    DoorAsking, DoorBefore, DoorConnecting, DoorDevice, DoorFound, DoorScreenGrant,
    DoorScreenShare, DoorStatus, DoorWish, DoorWishKind, Machine, MachineWork, MayWork, Request,
    RequestId, Response, Topic,
};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

pub(crate) mod allow;

/// What this window knows of the machines.
#[derive(Default)]
pub struct Machines {
    pub(crate) status: Option<DoorStatus>,
    /// The page is open, and followed.
    pub(crate) is_open: bool,
    pub(crate) page: Option<u64>,
    /// Whether one asks that nobody waited for.
    pub(crate) unasked: Option<u64>,
    /// Where agents may work, as long as the page is open.
    pub(crate) work: Option<MachineWork>,
    /// With what is asked: a new one, or a terminal for one of the person's own.
    pub(crate) asks: Option<DoorStatus>,
    /// Another device may come in at any time. `None`: the engine hasn't said yet.
    pub(crate) lets_in: Option<bool>,
}

impl AppStore {
    /// Connected (again).
    pub(crate) fn follow_machines(&mut self) {
        // (They are this computer's: not for a browser, nor for a window on another one.)
        if self.is_elsewhere() {
            return;
        }
        let Some(client) = self.client() else { return };
        self.machines.unasked = Some(client.subscribe(Topic::DoorAsks));
        self.machines.page = (self.machines.is_open).then(|| client.subscribe(Topic::DoorPage));
    }

    /// The line to the engine is gone, and with it whoever asked: the next one says again who does.
    pub(crate) fn nobody_asks(&mut self, cx: &mut Context<Self>) {
        (self.machines.unasked, self.machines.lets_in) = (None, None);
        if self.machines.asks.take().is_some() {
            cx.emit(crate::store::StoreEvent::MachineAsks);
        }
    }

    /// The page opens or closes.
    fn show_machines(&mut self, is_open: bool, cx: &mut Context<Self>) {
        let client = self.client();
        self.machines.is_open = is_open;
        (self.machines.status, self.machines.work) = (None, None);
        let before = self.machines.page.take();
        if let (Some(client), Some(page)) = (&client, before) {
            client.unsubscribe(page);
        }
        if is_open {
            self.machines.page = client.map(|client| client.subscribe(Topic::DoorPage));
        }
        // Who asks is on the main window while this page isn't there.
        cx.emit(crate::store::StoreEvent::MachineAsks);
    }

    pub(crate) fn on_machines(&mut self, sub: u64, status: DoorStatus, cx: &mut Context<Self>) {
        if self.machines.page == Some(sub) {
            self.machines.status = Some(status);
            // (It may be of another machine.)
            self.asks_of_work(Request::MachineWork, cx);
        } else if self.machines.unasked == Some(sub) {
            self.machines.lets_in = Some(status.lets_in);
            let is_asking = status.asking.is_some()
                || status.wish.is_some()
                || !status.screen_shares.is_empty();
            let asks = is_asking.then_some(status);
            let is_other = asks != self.machines.asks;
            self.machines.asks = asks;
            if is_other {
                cx.emit(crate::store::StoreEvent::MachineAsks);
            }
        }
        cx.notify();
    }
}

const REACH: &str = "Stay reachable";
pub(crate) const KEEP_AWAKE: &str = if cfg!(target_os = "macos") {
    "Keep this Mac awake"
} else {
    "Keep this computer awake"
};
/// So many that were found are on the page.
const MOST_FOUND: usize = 8;
/// So many addresses to pick from.
const MOST_CHOICES: usize = 6;
const COPY: &str = if cfg!(target_os = "macos") {
    "Copy this Mac\u{2019}s code"
} else {
    "Copy this computer\u{2019}s code"
};

impl AppStore {
    fn asks_of_work(&mut self, body: Request, cx: &mut Context<Self>) {
        self.request_result(body, cx, |store, result, cx| {
            match result {
                Ok(Response::MachineWork { work }) if store.machines.is_open => {
                    store.machines.work = Some(work);
                }
                Ok(_) => {}
                Err(err) => tracing::warn!(err = %err.message, "where agents may work"),
            }
            cx.notify();
        });
    }
}

pub(super) struct MachinesView {
    store: Entity<AppStore>,
    /// Protects Allow from a press that was meant for something else.
    just_came: Rc<RefCell<JustCame>>,
    /// The code of another computer's page, once that is what the person wants.
    code: Option<(Entity<InputState>, Subscription)>,
    /// What didn't work.
    error: Option<String>,
    /// A press is on its way.
    is_busy: bool,
    /// What a device that wishes for a terminal is to get, where the person pressed the other one: the device, and whether it may.
    picked: Option<(String, bool)>,
    /// What a device that wishes for the screen is to get, where the person picked another option on the card.
    screen_picked: Option<(String, DoorScreenGrant)>,
    /// What to do when one doesn't show up is on the page.
    is_helping: bool,
    /// The code that a phone scans is, too.
    shows_invite: bool,
    by_address: Option<ByAddress>,
    /// The invite as a picture, with what it says.
    picture: Option<(String, Arc<Image>)>,
    /// Until when nobody new may ask, and what redraws the page then.
    full: Option<(i64, gpui_kit::Task<()>)>,
    _subs: [Subscription; 2],
}

/// Connecting one by its SSH address.
struct ByAddress {
    field: Entity<InputState>,
    /// Those in the person's SSH settings.
    hosts: Vec<String>,
    _entered: Subscription,
}

fn may_words(may: MayWork) -> &'static str {
    match may {
        MayWork::Ask => "Ask in each chat",
        MayWork::Always => "Always",
        MayWork::Never => "Never",
    }
}

fn names(devices: &[DoorDevice]) -> String {
    let names: Vec<&str> = devices.iter().map(|device| device.name.as_str()).collect();
    match names.split_last() {
        Some((last, [])) => (*last).to_owned(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => String::new(),
    }
}

fn quiet(words: impl Into<SharedString>, p: &Palette) -> AnyElement {
    let words: SharedString = words.into();
    div()
        .id(words.clone())
        .reads(words.clone())
        .text_sm()
        .text_color(p.muted_foreground)
        .child(super::selectable(words))
        .into_any_element()
}

const ASKS_FOR_OWNER: &str = "Touch ID to open another Mac\u{2019}s terminal";
/// Ends the system's own sentence.
const NOT_ASKING: &str = "open other Macs\u{2019} terminals without asking";

/// A device says its name itself: that can't end the quote and go on with words of its own.
fn quoted(name: &str) -> String {
    let name = crate::command_text::line(name, 60);
    let is_quote = |c| matches!(c, '\u{201C}' | '\u{201D}' | '"');
    format!("\u{201C}{}\u{201D}", name.replace(is_quote, ""))
}

fn use_of(device: &DoorDevice) -> String {
    let before =
        (device.old_name.as_ref()).map(|name| format!("Used to be called {}.", quoted(name)));
    let last = match (device.uses_terminal, device.used_at) {
        (true, _) => Some("In use now.".to_owned()),
        (false, at) => at.map(|at| format!("Last used {}.", ago(at * 1000))),
    };
    let words: Vec<_> = before.into_iter().chain(last).collect();
    words.join(" ")
}

/// The six digits, in two groups (as they come: `154 480`).
fn digits(code: &str, p: &Palette) -> impl IntoElement + use<> {
    let digits: Vec<char> = code.chars().filter(|c| !c.is_whitespace()).collect();
    let half = digits.len() / 2;
    // (One after the other, not as a number.)
    let said: Vec<_> = digits.iter().map(char::to_string).collect();
    h_flex()
        .id("digits")
        .reads(said.join(" "))
        .gap_2()
        .children(digits.into_iter().enumerate().map(|(at, digit)| {
            div()
                .when(at == half, |d| d.ml_3())
                .w(px(34.))
                .h(px(44.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(8.))
                .bg(p.muted)
                .text_size(px(24.))
                .font_family(p.mono.clone())
                .font_weight(FontWeight::BOLD)
                .child(digit.to_string())
        }))
}

fn id_of(code: &str) -> RequestId {
    RequestId::from(format!("machine-{code}"))
}

/// Whether a key pressed this card's button that was meant for what was there before.
fn ignores(just_came: &Rc<RefCell<JustCame>>, code: &str, pressed: &ClickEvent, cx: &App) -> bool {
    let now = cx.background_executor().now();
    matches!(pressed, ClickEvent::Keyboard(_))
        && (just_came.borrow_mut()).ignores_key(&id_of(code), now)
}

/// A card that waits for the person.
fn card(
    just_came: &Rc<RefCell<JustCame>>,
    code: &str,
    content: gpui_kit::Div,
    p: &Palette,
) -> AnyElement {
    let id = id_of(code);
    let card = v_flex()
        .relative()
        .w_full()
        .p_5()
        .gap_4()
        .child(ink::sheet(p.foreground, p))
        .child(content.gap_4())
        .child(just_came::guard_among(just_came.clone(), &id));
    // (Its shadow falls outside.)
    let card = div().pt_2().pb_2().pr(px(4.)).child(card);
    opens(format!("machine-card-{code}"), card.into_any_element())
}

fn title(words: String) -> gpui_kit::Stateful<gpui_kit::Div> {
    div()
        .id("title")
        .heads(words.clone(), 2)
        .font_weight(FontWeight::SEMIBOLD)
        .child(super::selectable(words))
}

/// Whom else a yes lets in: nobody may be surprised by that afterwards.
fn comes_along(status: &DoorStatus, p: &Palette) -> Option<AnyElement> {
    let along = status.let_in_by_a_yes();
    (!along.is_empty()).then(|| {
        let words = format!("Can come in again then: {}", names(along));
        div()
            .child(quiet(words.clone(), p))
            .debug_selector(|| words)
            .into_any_element()
    })
}

/// What the person is asked of a new one. `answers`: Don't Allow and Allow.
fn question(
    asking: &DoorAsking,
    status: &DoorStatus,
    answers: [Button; 2],
    p: &Palette,
) -> gpui_kit::Div {
    let warning = if asking.is_over_ssh {
        Some("It has your login on this computer already. If you didn\u{2019}t just press Connect there, press Don\u{2019}t Allow.".to_owned())
    } else {
        let from = asking.unasked_from.as_ref();
        from.map(|name| format!("It is {name} on your Tailscale network."))
    };
    v_flex()
        .child(title(format!("Does {} show this number?", asking.name)))
        .child(digits(&asking.code, p))
        .child(quiet(
            "Then it can open this computer\u{2019}s projects, work with its agents and answer their questions.",
            p,
        ))
        .children(warning.map(|words| {
            div()
                .id("warning")
                .reads(words.clone())
                .text_sm()
                .child(super::selectable(words))
                .debug_selector(|| "machine-warning".into())
        }))
        .children(comes_along(status, p))
        .child(
            (h_flex().justify_end().gap_2()).children(answers.map(press::answers)),
        )
}

impl MachinesView {
    pub(super) fn new(store: &Entity<AppStore>, cx: &mut Context<Self>) -> Self {
        store.update(cx, |store, cx| store.show_machines(true, cx));
        MachinesView {
            _subs: [
                cx.observe(store, |_, _, cx| cx.notify()),
                cx.on_release(|this, cx| {
                    this.store
                        .update(cx, |store, cx| store.show_machines(false, cx))
                }),
            ],
            store: store.clone(),
            just_came: Rc::default(),
            code: None,
            error: None,
            is_busy: false,
            picked: None,
            screen_picked: None,
            is_helping: false,
            shows_invite: false,
            by_address: None,
            picture: None,
            full: None,
        }
    }

    fn ask(&mut self, body: Request, cx: &mut Context<Self>) {
        (self.error, self.is_busy) = (None, true);
        let this = cx.weak_entity();
        self.store.update(cx, |store, cx| {
            store.request_result(body, cx, move |store, result, cx| {
                if let Ok(Response::MachineWork { work }) = &result {
                    store.machines.work = Some(work.clone());
                }
                let _ = this.update(cx, |this, cx| {
                    this.is_busy = false;
                    this.error = result.err().map(|err| err.message);
                    cx.notify();
                });
            })
        });
        cx.notify();
    }

    fn connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((field, _)) = &self.code else { return };
        let to = field.read(cx).value().trim().to_owned();
        if !to.is_empty() {
            field.update(cx, |field, cx| field.set_value("", window, cx));
            self.ask(Request::DoorConnect { to }, cx);
        }
    }

    fn asking(
        &self,
        asking: &DoorAsking,
        status: &DoorStatus,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let answer = |allow: bool| {
            let code = asking.code.clone();
            cx.listener(move |this, pressed, _, cx| {
                if ignores(&this.just_came, &code, pressed, cx) {
                    return;
                }
                let code = code.clone();
                this.ask(Request::DoorAnswer { allow, code }, cx)
            })
        };
        let no = self.button(buttons::soft, "machine-no", "Don\u{2019}t Allow");
        let yes = self.button(buttons::main, "machine-yes", "Allow");
        let answers = [no.on_click(answer(false)), yes.on_click(answer(true))];
        let content = question(asking, status, answers, p);
        card(&self.just_came, &asking.code, content, p)
    }

    fn connecting(
        &self,
        new: &DoorConnecting,
        status: &DoorStatus,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let name = &new.name;
        let shown = new.code.clone().unwrap_or_default();
        let what = match (&new.problem, &new.code, new.has_said_yes) {
            (Some(_), _, _) => "over",
            (None, Some(_), false) => "code",
            (None, Some(_), true) => "there",
            (None, None, _) => "reaching",
        };
        let shown_as = format!("{what}{shown}");
        let answer = |allow: bool| {
            let (card, code) = (shown_as.clone(), shown.clone());
            cx.listener(move |this, pressed, _, cx| {
                if ignores(&this.just_came, &card, pressed, cx) {
                    return;
                }
                let code = code.clone();
                this.ask(Request::DoorConfirm { allow, code }, cx)
            })
        };
        let no = |label| {
            self.button(buttons::soft, "machine-no", label)
                .on_click(answer(false))
        };
        let waits = |words: String| {
            h_flex()
                .gap_2()
                .items_center()
                .child(spinner::Spinner::new().small().color(p.muted_foreground))
                .child(title(words))
        };
        let content = v_flex();
        let content = match (&new.problem, &new.code, new.has_said_yes) {
            (Some(why), _, _) => {
                content
                    .child(title(format!("{name} isn\u{2019}t connected")))
                    .child(quiet(why.clone(), p))
                    .child(h_flex().justify_end().child(press::answers(no("OK"))))
            }
            (None, Some(code), false) => {
                content
                    .child(title(format!("Does {name} show this number?")))
                    .child(digits(code, p))
                    .child(quiet(
                        "Then each can open the other\u{2019}s projects and work with its agents. Press Allow on both.",
                        p,
                    ))
                    .children(comes_along(status, p))
                    .child(
                        h_flex()
                            .justify_end()
                            .gap_2()
                            .child(press::answers(no("Don\u{2019}t Allow")))
                            .child(press::answers(self.button(buttons::main, "machine-yes", "Allow").on_click(answer(true)))),
                    )
            }
            (None, Some(code), true) if new.is_over_ssh => {
                content
                    .child(title("Check the number".into()))
                    .child(quiet(
                        "Your other machine should show the same one. Press Allow there, or run \u{201C}aere devices allow\u{201D} in a terminal on it.",
                        p,
                    ))
                    .child(digits(code, p))
                    .child(waits(format!("Waiting for {name}\u{2026}")))
                    .child(h_flex().justify_end().child(press::answers(no("Cancel"))))
            }
            (None, Some(code), true) => {
                content
                    .child(waits(format!("Now press Allow on {name}")))
                    .child(digits(code, p))
                    .child(h_flex().justify_end().child(press::answers(no("Cancel"))))
            }
            (None, None, _) => {
                content
                    .child(waits(format!("Connecting to {name}\u{2026}")))
                    .child(h_flex().justify_end().child(press::answers(no("Cancel"))))
            }
        };
        card(&self.just_came, &shown_as, content, p)
    }

    /// A device that is in already wants a terminal or the screen here.
    fn wishes(&self, wish: &DoorWish, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        if wish.kind != DoorWishKind::Terminal {
            return self.screen_wishes(wish, p, cx);
        }
        let shown_as = format!("wish {}", wish.device);
        let picked = self.picked.as_ref().filter(|(of, _)| *of == wish.device);
        let is_on = picked.is_none_or(|(_, is_on)| *is_on);
        let answer = |is_yes: bool| {
            let (card, id) = (shown_as.clone(), wish.device.clone());
            cx.listener(move |this, pressed, _, cx| {
                if ignores(&this.just_came, &card, pressed, cx) {
                    return;
                }
                this.picked = None;
                let (id, terminal) = (id.clone(), is_yes.then_some(is_on));
                this.ask(Request::DoorWish { id, terminal }, cx)
            })
        };
        let choice = |id: &'static str, label: &'static str, on: bool| {
            let (card, device) = (shown_as.clone(), wish.device.clone());
            let button = buttons::pick(id, is_on == on)
                .on_row()
                .label(label)
                .debug_selector(move || id.into())
                .on_click(cx.listener(move |this, pressed, _, cx| {
                    if !ignores(&this.just_came, &card, pressed, cx) {
                        this.picked = Some((device.clone(), on));
                        cx.notify();
                    }
                }));
            press::answers(button)
        };
        let title = format!("Let {} use a terminal on this {THIS}?", quoted(&wish.name));
        let before =
            (wish.old_name.as_ref()).map(|name| format!("It used to be called {}.", quoted(name)));
        let content = v_flex()
            .child(self::title(title.clone()).debug_selector(|| title))
            .children(before.map(|words| quiet(words, p)))
            .child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .child(div().flex_1().child("Terminal"))
                    .child(choice("wish-off", "Off", false))
                    .child(choice("wish-on", "On", true)),
            )
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(press::answers(
                        self.button(buttons::soft, "wish-no", "Don\u{2019}t Allow")
                            .on_click(answer(false)),
                    ))
                    .child(press::answers(
                        self.button(buttons::main, "wish-yes", "Allow")
                            .on_click(answer(true)),
                    )),
            );
        card(&self.just_came, &shown_as, content, p)
    }

    /// A device that is in already wants to see or control this computer's screen.
    fn screen_wishes(&self, wish: &DoorWish, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let shown_as = format!("wish {}", wish.device);
        let default_pick = match wish.kind {
            DoorWishKind::Control => DoorScreenGrant::Control,
            _ => DoorScreenGrant::Look,
        };
        let picked = self
            .screen_picked
            .as_ref()
            .filter(|(of, _)| *of == wish.device)
            .map_or(default_pick, |(_, grant)| *grant);
        let answer = |is_yes: bool| {
            let (card, id) = (shown_as.clone(), wish.device.clone());
            cx.listener(move |this, pressed, _, cx| {
                if ignores(&this.just_came, &card, pressed, cx) {
                    return;
                }
                this.screen_picked = None;
                let (id, screen) = (id.clone(), is_yes.then_some(picked));
                this.ask(Request::DoorScreenWish { id, screen }, cx)
            })
        };
        let choice = |id: &'static str, label: &'static str, grant: DoorScreenGrant| {
            let (card, device) = (shown_as.clone(), wish.device.clone());
            let button = buttons::pick(id, picked == grant)
                .on_row()
                .label(label)
                .accessibility_label(format!("Screen for {}: {label}", wish.name))
                .debug_selector(move || id.into())
                .on_click(cx.listener(move |this, pressed, _, cx| {
                    if !ignores(&this.just_came, &card, pressed, cx) {
                        this.screen_picked = Some((device.clone(), grant));
                        cx.notify();
                    }
                }));
            press::answers(button)
        };
        let verb = match wish.kind {
            DoorWishKind::Control => "use",
            _ => "see",
        };
        let title = format!(
            "Let {} {verb} this {THIS}\u{2019}s screen?",
            quoted(&wish.name)
        );
        let before =
            (wish.old_name.as_ref()).map(|name| format!("It used to be called {}.", quoted(name)));
        let content = v_flex()
            .child(self::title(title.clone()).debug_selector(|| title))
            .children(before.map(|words| quiet(words, p)))
            .child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .child(div().flex_1().child("Screen"))
                    .child(choice("wish-screen-off", "Off", DoorScreenGrant::Off))
                    .child(choice("wish-screen-look", "Look", DoorScreenGrant::Look))
                    .child(choice(
                        "wish-screen-control",
                        "Control",
                        DoorScreenGrant::Control,
                    )),
            )
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(press::answers(
                        self.button(buttons::soft, "wish-no", "Don\u{2019}t Allow")
                            .on_click(answer(false)),
                    ))
                    .child(press::answers(
                        self.button(buttons::main, "wish-yes", "Allow")
                            .on_click(answer(true)),
                    )),
            );
        card(&self.just_came, &shown_as, content, p)
    }

    /// Screen Off / Look / Control row for one device, with Stop while it is viewing now.
    fn screen_grant(
        &self,
        at: usize,
        device: &DoorDevice,
        status: &DoorStatus,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let choice = |label: &'static str, grant: DoorScreenGrant, key: &'static str| {
            let id = device.id.clone();
            let name = format!("screen-grant-{key}-{at}");
            buttons::pick(
                SharedString::from(format!("screen-grant-{key}-{id}")),
                device.screen_grant == grant,
            )
            .on_row()
            .label(label)
            .accessibility_label(format!("Screen for {}: {label}", device.name))
            .disabled(self.is_busy)
            .debug_selector(move || name)
            .on_click(cx.listener(move |this, _, _, cx| {
                let id = id.clone();
                this.ask(Request::DoorScreenGrant { id, screen: grant }, cx)
            }))
        };
        let stop = device.views_screen.then(|| {
            let id = device.id.clone();
            let name = format!("screen-stop-{at}");
            buttons::soft(SharedString::from(format!("screen-stop-{id}")))
                .on_row()
                .label("Stop")
                .accessibility_label(format!("Stop sharing screen with {}", device.name))
                .disabled(self.is_busy)
                .debug_selector(move || name)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.ask(Request::DoorStopScreen { id: id.clone() }, cx)
                }))
        });
        let control = h_flex()
            .gap_1()
            .children(stop)
            .child(choice("Off", DoorScreenGrant::Off, "off"))
            .child(choice("Look", DoorScreenGrant::Look, "look"))
            .child(choice("Control", DoorScreenGrant::Control, "control"));
        let note = if device.views_screen {
            "Viewing now."
        } else if device.screen_grant != DoorScreenGrant::Off && !status.screen_allowed {
            "Screen Recording is off."
        } else if device.screen_grant == DoorScreenGrant::Control && !status.control_allowed {
            "Accessibility is off."
        } else {
            ""
        };
        let kind = match (device.is_phone, &device.machine) {
            (true, _) => "phone",
            (_, Some(machine)) => &machine.kind,
            _ => "",
        };
        super::look::pictured(
            picture(kind, &device.name, 28., p.dark),
            &device.name,
            note,
            Some(control.into_any_element()),
            p,
        )
    }

    /// Whether this device may use a terminal here, and when it did.
    fn grant(
        &self,
        at: usize,
        device: &DoorDevice,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let choice = |label: &'static str, on: bool| {
            let id = device.id.clone();
            let name = format!("grant-{}-{at}", label.to_lowercase());
            buttons::pick(
                SharedString::from(format!("grant-{on}-{id}")),
                device.may_use_terminal == on,
            )
            .on_row()
            .label(label)
            .accessibility_label(format!("Terminal for {}: {label}", device.name))
            .disabled(self.is_busy)
            .debug_selector(move || name)
            .on_click(cx.listener(move |this, _, _, cx| {
                let (id, terminal) = (id.clone(), on);
                this.ask(Request::DoorGrant { id, terminal }, cx)
            }))
        };
        let control = h_flex()
            .gap_1()
            .child(choice("Off", false))
            .child(choice("On", true));
        let kind = match (device.is_phone, &device.machine) {
            (true, _) => "phone",
            (_, Some(machine)) => &machine.kind,
            _ => "",
        };
        let control = Some(control.into_any_element());
        Self::line((kind, &device.name), use_of(device), control, p)
    }

    /// Whether whoever sits here has to show that it is theirs, before a terminal of another machine opens.
    fn asks_for_owner(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let home = self.store.read(cx).paths().home.clone();
        let kept = owner::terminals(&home, cx);
        let control = Switch::new("terminals-ask")
            .accessibility_label(ASKS_FOR_OWNER)
            .checked(kept.asks)
            .on_click(cx.listener(move |this, on: &bool, _, cx| {
                if *on {
                    return this.keeps_asking(true, cx);
                }
                // (Or anybody who sits here could.)
                let is_here = owner::is_here(NOT_ASKING, cx);
                cx.spawn(async move |this, cx| {
                    let answer = is_here.await;
                    _ = this.update(cx, |this, cx| match answer {
                        // (Where there is no password it keeps nobody out, and could never be turned off.)
                        Answer::Yes | Answer::CantAsk(owner::Why::NoPassword) => {
                            this.keeps_asking(false, cx);
                        }
                        Answer::CantAsk(why) => {
                            this.error = Some(why.words().into());
                            cx.notify();
                        }
                        Answer::No => {}
                    });
                })
                .detach();
            }));
        let control = div()
            .child(control)
            .debug_selector(|| "terminals-ask".into());
        super::look::row(ASKS_FOR_OWNER, "", control.into_any_element(), p)
    }

    fn keeps_asking(&mut self, asks: bool, cx: &mut Context<Self>) {
        self.error = None;
        let home = self.store.read(cx).paths().home.clone();
        let mut kept = owner::terminals(&home, cx);
        kept.asks = asks;
        owner::keep_terminals(&home, kept, cx);
        cx.notify();
    }

    /// `look`: one of [`buttons`].
    fn button(
        &self,
        look: fn(&'static str) -> Button,
        id: &'static str,
        label: &'static str,
    ) -> Button {
        (look(id).on_row().label(label))
            .disabled(self.is_busy)
            .debug_selector(move || id.into())
    }

    /// A machine or a device, with its picture.
    fn line(
        (kind, name): (&str, &str),
        state: String,
        control: Option<AnyElement>,
        p: &Palette,
    ) -> AnyElement {
        super::look::pictured(picture(kind, name, 28., p.dark), name, &state, control, p)
    }

    /// This computer, as the others see it.
    fn this_box(
        &self,
        page: Boxes,
        status: &DoorStatus,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Boxes {
        let state = match status.is_answering {
            true => "Your other machines can connect to it.",
            false => "Your other machines can see it while this page is open.",
        };
        let this = (status.kind.as_str(), status.name.as_str());
        let page =
            (page.part(format!("This {THIS}"))).child(Self::line(this, state.into(), None, p));
        let share = Switch::new("machine-share")
            .accessibility_label("Let your devices in")
            .checked(status.is_sharing)
            .on_click(
                cx.listener(|this, on: &bool, _, cx| this.ask(Request::DoorShare { on: *on }, cx)),
            );
        let reach = Switch::new("machine-reach")
            .accessibility_label(REACH)
            .checked(self.store.read(cx).threads_config.keep_working)
            .on_click(cx.listener(|this, on: &bool, _, cx| this.keeps_working(*on, cx)));
        let reach = div().child(reach).debug_selector(|| "machine-reach".into());
        let start = Switch::new("machine-start-at-login")
            .accessibility_label("Start at login")
            .checked(self.store.read(cx).threads_config.start_at_login)
            .on_click(cx.listener(|this, on: &bool, _, cx| this.starts_at_login(*on, cx)));
        let start = div()
            .child(start)
            .debug_selector(|| "machine-start-at-login".into());
        let awake = Switch::new("machine-keep-awake")
            .accessibility_label(KEEP_AWAKE)
            .checked(self.store.read(cx).threads_config.keep_awake)
            .on_click(cx.listener(|this, on: &bool, _, cx| this.keeps_awake(*on, cx)));
        let awake = div()
            .child(awake)
            .debug_selector(|| "machine-keep-awake".into());
        page.child(super::look::row(
            "Let your devices in",
            "",
            share.into_any_element(),
            p,
        ))
        .child(super::look::row(
            REACH,
            "Agents keep working and your machines get in, also when you close Aere.",
            reach.into_any_element(),
            p,
        ))
        .child(super::look::row(
            "Start at login",
            "Open Aere when you log in.",
            start.into_any_element(),
            p,
        ))
        .child(super::look::row(
            KEEP_AWAKE,
            "While other devices may open its projects, keep it from sleeping by itself. The screen may still go dark.",
            awake.into_any_element(),
            p,
        ))
    }

    fn keeps_working(&mut self, on: bool, cx: &mut Context<Self>) {
        let paths = self.store.read(cx).paths().clone();
        let key = ["threads", "keep_working"];
        let written = crate::host::write_setting(&paths, &key, loft_config::SettingValue::Bool(on));
        if let Some(err) = written.err() {
            self.error = Some(format!("Couldn\u{2019}t save: {err:#}"));
            cx.notify();
            return;
        }
        (self.store).update(cx, |store, cx| store.reload_agent_prefs(cx));
        self.sync_login_item(&paths, cx);
        cx.notify();
    }

    fn starts_at_login(&mut self, on: bool, cx: &mut Context<Self>) {
        let paths = self.store.read(cx).paths().clone();
        let key = ["threads", "start_at_login"];
        let written = crate::host::write_setting(&paths, &key, loft_config::SettingValue::Bool(on));
        if let Some(err) = written.err() {
            self.error = Some(format!("Couldn\u{2019}t save: {err:#}"));
            cx.notify();
            return;
        }
        (self.store).update(cx, |store, cx| store.reload_agent_prefs(cx));
        self.sync_login_item(&paths, cx);
        cx.notify();
    }

    fn keeps_awake(&mut self, on: bool, cx: &mut Context<Self>) {
        let paths = self.store.read(cx).paths().clone();
        let key = ["threads", "keep_awake"];
        let written = crate::host::write_setting(&paths, &key, loft_config::SettingValue::Bool(on));
        if let Some(err) = written.err() {
            self.error = Some(format!("Couldn\u{2019}t save: {err:#}"));
            cx.notify();
            return;
        }
        self.error = None;
        (self.store).update(cx, |store, cx| {
            store.reload_agent_prefs(cx);
            store.request(Request::ReloadConfig, cx, |_, _, _| {});
        });
        cx.notify();
    }

    fn sync_login_item(&mut self, paths: &loft_config::Paths, cx: &mut Context<Self>) {
        self.error = None;
        let (keep_working, start_at_login) = {
            let store = self.store.read(cx);
            (
                store.threads_config.keep_working,
                store.threads_config.start_at_login,
            )
        };
        if !crate::login_item::follow(paths, keep_working, start_at_login)
            && keep_working
            && start_at_login
        {
            self.error = Some(if cfg!(target_os = "macos") {
                "macOS didn\u{2019}t allow the login item. Turn it on in System Settings, General, Login Items."
            } else {
                "Start at login couldn\u{2019}t be turned on."
            }
            .into());
        }
    }

    /// One that this computer opens.
    fn connected(
        &self,
        at: usize,
        machine: &Machine,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let options = buttons::flat(("machine-options", at), cx)
            .label("Options")
            .dropdown_caret(true)
            .accessibility_label(format!("Options for {}", machine.name))
            .debug_selector(move || format!("machine-options-{at}"))
            .dropdown_menu(options(&self.store, &machine.id));
        let state = in_settings(machine, chrono::Utc::now().timestamp_millis());
        let control = Some(options.into_any_element());
        Self::line((&machine.kind, &machine.name), state, control, p)
    }

    /// One that can come in here, and isn't opened from here: a phone, or a machine that came over SSH.
    fn device(
        &self,
        at: usize,
        device: &DoorDevice,
        is_sharing: bool,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let kind = if device.is_phone { "phone" } else { "" };
        let what = if device.is_phone { "iPhone. " } else { "" };
        let state = match device.is_here {
            true => format!("{what}Connected now."),
            false if !is_sharing => format!("{what}Can\u{2019}t come in."),
            false => format!("{what}Last here {}.", ago(device.last_seen * 1000)),
        };
        let (store, of) = (self.store.clone(), device.clone());
        let remove = buttons::flat(("machine-remove", at), cx)
            .label("Remove\u{2026}")
            .accessibility_label(format!("Remove {}\u{2026}", device.name))
            .debug_selector(move || format!("machine-remove-{at}"))
            .on_click(move |_, window, cx| ask_to_remove(&store, &of, window, cx));
        let control = Some(remove.into_any_element());
        Self::line((kind, &device.name), state, control, p)
    }

    /// One that could be connected.
    fn found(
        &self,
        at: usize,
        one: &DoorFound,
        waits: bool,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = match (&one.sign, one.before) {
            (None, _) => "Aere doesn\u{2019}t answer there yet",
            (_, Some(DoorBefore::Ended)) => "Ready to connect again",
            (_, Some(DoorBefore::OneWay)) => "Opens only one way. Connect opens both.",
            _ if one.is_over_tailscale => "Ready to connect, over Tailscale",
            _ => "Ready to connect",
        };
        let connect = one.sign.clone().map(|sign| {
            buttons::main(("machine-connect", at))
                .on_row()
                .label("Connect")
                .accessibility_label(format!("Connect {}", one.name))
                .disabled(self.is_busy || waits)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.ask(Request::DoorConnect { to: sign.clone() }, cx)
                }))
                .debug_selector(move || format!("machine-connect-{at}"))
                .into_any_element()
        });
        Self::line((&one.kind, &one.name), state.into(), connect, p)
    }

    /// Those that could be connected, or that it looks for them.
    fn others(
        &self,
        page: Boxes,
        status: &DoorStatus,
        has_one: bool,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Boxes {
        let mut page = page.part(match has_one {
            true => "Add another machine",
            false => "Your other machines",
        });
        if self.is_helping || !status.is_offline {
            let help = buttons::bare("machine-help")
                .low()
                .label(match self.is_helping {
                    true => "Hide Help",
                    false => "It Doesn\u{2019}t Show Up\u{2026}",
                })
                .debug_selector(|| "machine-help".into())
                .on_click(cx.listener(|this, _, window, cx| this.helps(window, cx)));
            page = page.beside(help);
        }
        // Those that are ready first.
        let mut found: Vec<_> = status.found.iter().collect();
        found.sort_by_key(|one| one.sign.is_none());
        found.truncate(MOST_FOUND);
        let has_ready = found.iter().any(|one| one.sign.is_some());
        // One at a time.
        let connects = |it: &DoorConnecting| it.problem.is_none();
        let waits = status.connecting.as_ref().is_some_and(connects) || status.asking.is_some();
        let is_empty = found.is_empty();
        for (at, one) in found.into_iter().enumerate() {
            page = page.child(self.found(at, one, waits, p, cx));
        }
        if status.is_offline {
            let title = format!("This {THIS} is offline");
            let note = "Your other machines show up here when it\u{2019}s back.";
            return page.child(super::look::row(&title, note, div().into_any_element(), p));
        }
        if has_ready {
            return page;
        }
        let looks = spinner::Spinner::new().small().color(p.muted_foreground);
        let looks = div().flex().justify_center().child(looks);
        let note = match is_empty {
            true => "Open Settings, Your Machines there too.",
            false => "",
        };
        page.child(super::look::pictured(
            looks,
            "Looking for your other machines\u{2026}",
            note,
            None,
            p,
        ))
    }

    fn helps(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.is_helping = !self.is_helping;
        (self.shows_invite, self.by_address, self.code) = (false, None, None);
        if self.is_helping {
            self.wants_code(window, cx);
        }
        cx.notify();
    }

    /// What it can be when one doesn't show up.
    fn help(
        &mut self,
        page: Boxes,
        status: &DoorStatus,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Boxes {
        let row = super::look::row;
        let nothing = || div().into_any_element();
        let tailscale = self
            .button(buttons::soft, "machine-tailscale", "Get Tailscale")
            .on_click(|_, _, cx| {
                crate::file_links::open_outside("https://tailscale.com/download", cx)
            });
        // (Its field is there already.)
        let address = self.by_address.is_none().then(|| {
            self.button(buttons::soft, "machine-address", "Use an Address\u{2026}")
                .on_click(cx.listener(|this, _, window, cx| this.wants_address(window, cx)))
        });
        let address = address.map_or_else(nothing, IntoElement::into_any_element);
        let phone = (status.invite.is_some() && !self.shows_invite).then(|| {
            self.button(buttons::soft, "machine-phone", "Connect an iPhone\u{2026}")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.shows_invite = true;
                    cx.notify();
                }))
        });
        let phone = phone.map_or_else(nothing, IntoElement::into_any_element);
        let page = page
            .part("If another device doesn\u{2019}t show up")
            .child(row(
                "Is Aere open there, on this page?",
                "Settings, Your Machines. Both need the newest Aere: menu Aere, Check for Updates.",
                nothing(),
                p,
            ))
            .child(row(
                "Are both on the same network?",
                "Put both on the same Wi-Fi, or connect them with a cable. Some networks keep devices apart, a guest Wi-Fi often does.",
                nothing(),
                p,
            ))
            .child(row(
                "Away from each other, or on a Wi-Fi that keeps devices apart?",
                "With Tailscale on both they reach each other from anywhere. Sign in with the same account; Aere does the rest.",
                tailscale.into_any_element(),
                p,
            ))
            .child(row(
                "A server or a Linux machine?",
                "Connect with the address you use for SSH.",
                address,
                p,
            ))
            .child(row(
                "Your iPhone?",
                &format!("Aere Agents there finds this {THIS} by itself. If it doesn\u{2019}t, let it scan this {THIS}\u{2019}s code."),
                phone,
                p,
            ));
        let invite = status.invite.as_ref().filter(|_| self.shows_invite);
        let page = match invite.cloned() {
            Some(invite) => page.child(self.invite(&invite)),
            None => page,
        };
        page.under(self.code_row(status.invite.as_ref(), cx))
    }

    /// The person gives the address that they use for SSH.
    fn address(
        &self,
        page: Boxes,
        status: &DoorStatus,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Boxes {
        let Some(by_address) = &self.by_address else {
            return page;
        };
        let on_tailscale = (status.found.iter())
            .filter_map(|one| Some((one.address.clone()?, "On Tailscale, online now.")));
        let from_settings =
            (by_address.hosts.iter()).map(|host| (host.clone(), "From your SSH settings."));
        let choices = from_settings.chain(on_tailscale).take(MOST_CHOICES);
        let mut page = page
            .part("Connect with an address")
            .note("For a machine you reach with SSH. Aere has to be open there.");
        for (at, (address, note)) in choices.enumerate() {
            let to = address.clone();
            let connect = buttons::flat(("machine-pick", at), cx)
                .label("Connect")
                .accessibility_label(format!("Connect {address}"))
                .disabled(self.is_busy)
                .debug_selector(move || format!("machine-pick-{at}"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let address = to.clone();
                    this.ask(Request::DoorConnectSsh { address }, cx)
                }));
            page = page.child(super::look::row(
                &address,
                note,
                connect.into_any_element(),
                p,
            ));
        }
        let field = h_flex()
            .py_2()
            .gap_2()
            .child(div().flex_1().child(Input::new(&by_address.field).small()))
            .child(
                self.button(buttons::main, "machine-address-connect", "Connect")
                    .on_click(cx.listener(|this, _, _, cx| this.connect_by_address(cx))),
            );
        page.child(field)
    }

    fn wants_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let field = cx.new(|cx| InputState::new(window, cx).placeholder("me@workbox.local"));
        field.update(cx, |field, cx| field.focus(window, cx));
        let entered = cx.subscribe(&field, |this, _, event, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.connect_by_address(cx);
            }
        });
        self.by_address = Some(ByAddress {
            field,
            hosts: crate::remote::ssh_config_hosts(),
            _entered: entered,
        });
        cx.notify();
    }

    fn connect_by_address(&mut self, cx: &mut Context<Self>) {
        let Some(by_address) = &self.by_address else {
            return;
        };
        let address = by_address.field.read(cx).value().trim().to_owned();
        if address.is_empty() {
            self.error = Some("Pick a machine, or type its address.".into());
            return cx.notify();
        }
        self.ask(Request::DoorConnectSsh { address }, cx);
    }

    /// Where agents may work. The other machines' agents on this one, as long as one may come in; then this one's on each of the others.
    fn work(&self, status: &DoorStatus, p: &Palette, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(work) = self.store.read(cx).machines.work.clone() else {
            return Vec::new();
        };
        let lets_in = status.devices.iter().any(|device| !device.is_phone);
        let here = work.here.filter(|_| lets_in).map(|may| {
            let note = "For the agents of your other machines.";
            let menu = self.may_menu("machine-work-here".into(), (may, false), None, cx);
            super::look::row(&format!("This {THIS}"), note, menu, p)
        });
        let others = work.machines.into_iter().enumerate().map(|(at, one)| {
            let (may, note) = match one.is_shut {
                true => (MayWork::Never, "Set to Never on that machine."),
                false if one.is_open => (one.may, "Set to Always on that machine."),
                false => (one.may, ""),
            };
            let id = format!("machine-work-{at}");
            let menu = self.may_menu(id.into(), (may, one.is_shut), Some(one.id), cx);
            super::look::row(&one.name, note, menu, p)
        });
        here.into_iter().chain(others).collect()
    }

    fn may_menu(
        &self,
        id: SharedString,
        (now, is_fixed): (MayWork, bool),
        machine: Option<String>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let view = cx.entity();
        buttons::pop_up(id.clone())
            .debug_selector(move || id.to_string())
            .label(may_words(now))
            .disabled(self.is_busy || is_fixed)
            .dropdown_menu(move |menu, _, _| {
                let all = [MayWork::Ask, MayWork::Always, MayWork::Never];
                all.into_iter().fold(menu, |menu, may| {
                    let (view, machine) = (view.clone(), machine.clone());
                    let item = PopupMenuItem::new(may_words(may)).checked(may == now);
                    menu.item(item.on_click(move |_, _, cx| {
                        let machine = machine.clone();
                        let set = Request::SetMachineWork { machine, may };
                        view.update(cx, |this, cx| this.ask(set, cx));
                    }))
                })
            })
            .into_any_element()
    }

    /// For a phone's camera.
    fn invite(&mut self, invite: &str) -> AnyElement {
        if self.picture.as_ref().is_none_or(|(of, _)| of != invite) {
            self.picture = qr_svg(invite).map(|svg| {
                let picture = Image::from_bytes(ImageFormat::Svg, svg);
                (invite.to_owned(), Arc::new(picture))
            });
        }
        let picture = self.picture.as_ref().map(|(_, picture)| {
            // (White around it in the dark too: scanners need that.)
            img(picture.clone()).size(px(148.)).rounded(px(8.))
        });
        h_flex()
            .py_3()
            .gap_5()
            .items_center()
            .children(picture)
            .child(div().flex_1().min_w_0().text_sm().child(super::selectable(
                "Scan this in Aere Agents on your iPhone.",
            )))
            .into_any_element()
    }

    /// For one that isn't found: a code goes from one page to the other.
    fn code_row(&self, invite: Option<&String>, cx: &mut Context<Self>) -> AnyElement {
        let Some((field, _)) = &self.code else {
            return div().into_any_element();
        };
        let row = h_flex()
            .pt_3()
            .gap_2()
            .child(div().flex_1().child(Input::new(field).small()))
            .child(
                self.button(buttons::main, "machine-code-connect", "Connect")
                    .on_click(cx.listener(|this, _, window, cx| this.connect(window, cx))),
            );
        let copy = invite.cloned().map(|invite| {
            let button = buttons::bare("machine-copy").on_row();
            let words = COPY;
            buttons::copies(button, "machine-copy", words, move || invite.clone())
        });
        let rows = v_flex()
            .gap_2()
            .child(row)
            .child(h_flex().ml(px(-8.)).children(copy));
        opens("machine-code-row", rows.into_any_element())
    }

    fn wants_code(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let field =
            cx.new(|cx| InputState::new(window, cx).placeholder("The other machine\u{2019}s code"));
        let entered = cx.subscribe_in(&field, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.connect(window, cx);
            }
        });
        self.code = Some((field, entered));
        cx.notify();
    }
}

impl Render for MachinesView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        let now = cx.background_executor().now();
        self.just_came.borrow_mut().next_frame(now);
        let Some(status) = self.store.read(cx).machines.status.clone() else {
            self.screen_picked = None;
            return Boxes::new(&p);
        };
        let keeps_screen_pick = status.wish.as_ref().is_some_and(|wish| {
            wish.kind != DoorWishKind::Terminal
                && self
                    .screen_picked
                    .as_ref()
                    .is_some_and(|(of, _)| *of == wish.device)
        });
        if !keeps_screen_pick {
            self.screen_picked = None;
        }
        let trouble = |words: String| {
            div()
                .text_size(px(13.))
                .text_color(p.danger)
                .child(super::selectable(words))
                .debug_selector(|| "machines-trouble".into())
        };
        let problems = (status.problem.iter()).chain(&self.error).cloned();
        let left = (status.full_until).map(|until| until - chrono::Utc::now().timestamp());
        let is_full = left.is_some_and(|left| left > 0);
        // It goes when that is over.
        if status.full_until != self.full.as_ref().map(|(until, _)| *until) {
            self.full = status.full_until.zip(left).map(|(until, left)| {
                let over = std::time::Duration::from_secs(left.max(0).cast_unsigned());
                let over = cx.background_executor().timer(over);
                let redraw = cx.spawn(async move |this, cx| {
                    over.await;
                    let _ = this.update(cx, |_, cx| cx.notify());
                });
                (until, redraw)
            });
        }
        let full = is_full.then(|| {
            "Too many tried to connect. A new one can ask again in a few minutes.".to_owned()
        });
        let mut page = self.this_box(Boxes::new(&p), &status, &p, cx);
        for words in problems.chain(full) {
            page = page.under(trouble(words));
        }
        if let Some(new) = &status.connecting {
            page = page.under(self.connecting(new, &status, &p, cx));
        }
        if let Some(asking) = &status.asking {
            page = page.under(self.asking(asking, &status, &p, cx));
        }
        if let Some(wish) = &status.wish {
            page = page.under(self.wishes(wish, &p, cx));
        }
        let machines = self.store.read(cx).other_machines.all().to_vec();
        if !machines.is_empty() {
            page = page.part("Connected");
            for (at, machine) in machines.iter().enumerate() {
                page = page.child(self.connected(at, machine, &p, cx));
            }
        }
        // (Over those that were found: they come by themselves, and nothing may move under a press here.)
        // Another Mac's terminal can be opened from here only once there is another Mac.
        let has_macs = machines.iter().any(|machine| is_mac(&machine.kind));
        let asks = owner::can_ask(cx) && has_macs;
        if !status.devices.is_empty() && status.screen_offered {
            page = page.part(format!("Screen of this {THIS}"));
            for (at, device) in status.devices.iter().enumerate() {
                page = page.child(self.screen_grant(at, device, &status, &p, cx));
            }
        }
        if !status.devices.is_empty() {
            page = page.part(format!("Terminal of this {THIS}"));
            for (at, device) in status.devices.iter().enumerate() {
                page = page.child(self.grant(at, device, &p, cx));
            }
        } else if asks {
            page = page.part("Terminals");
        }
        if asks {
            page = page.child(self.asks_for_owner(&p, cx));
        }
        let work = self.work(&status, &p, cx);
        if !work.is_empty() {
            page = page.part("Agents may work on").children(work);
        }
        page = self.others(page, &status, !machines.is_empty(), &p, cx);
        if self.is_helping {
            // (First: whoever wants to type one doesn't have to look for the field.)
            page = self.address(page, &status, &p, cx);
            page = self.help(page, &status, &p, cx);
        }
        let is_opened = |device: &DoorDevice| machines.iter().any(|it| it.id == device.id);
        let come_in: Vec<_> = (status.devices.iter())
            .filter(|device| !is_opened(device))
            .collect();
        if !come_in.is_empty() {
            page = page.part(format!("Can open this {THIS}"));
            for (at, device) in come_in.into_iter().enumerate() {
                page = page.child(self.device(at, device, status.is_sharing, &p, cx));
            }
        }
        page
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(name: &str) -> DoorDevice {
        DoorDevice {
            id: name.into(),
            name: name.into(),
            is_phone: true,
            allowed_at: 0,
            last_seen: 0,
            is_here: false,
            may_use_terminal: false,
            uses_terminal: false,
            screen_grant: DoorScreenGrant::Off,
            views_screen: false,
            used_at: None,
            old_name: None,
            machine: None,
        }
    }

    #[test]
    fn everybody_who_comes_along_is_named() {
        let all = [device("Phone"), device("Laptop"), device("Studio")];
        assert_eq!(names(&all[..1]), "Phone");
        assert_eq!(names(&all[..2]), "Phone and Laptop");
        assert_eq!(names(&all), "Phone, Laptop and Studio");
    }
}
