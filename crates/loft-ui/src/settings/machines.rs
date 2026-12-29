// Changed for Aere Agents: new here.
//! Settings ▸ Your machines: the person's iPhone and their other computers. Which may come in here, which are open from here, and connecting a
//! new one. A new one may ask only while this page is open (`Topic::DoorPage`), and a yes counts only for the digits that were on the screen.

use super::web::{ago, qr_svg};
use crate::agent_setup::opens;
use crate::just_came::{self, JustCame};
use crate::store::AppStore;
use crate::theme::Palette;
use crate::{ink, spinner};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext as _, ClickEvent, ClipboardItem, Context, Entity, FontWeight,
    Image, ImageFormat, InteractiveElement as _, IntoElement, ParentElement as _, Render,
    SharedString, Styled as _, Subscription, Window, div, img, prelude::FluentBuilder as _, px,
};
use loft_protocol::{
    DoorAsking, DoorConnecting, DoorDevice, DoorFound, DoorMachineState, DoorStatus, Request,
    RequestId, Topic,
};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

/// What this window knows of the machines.
#[derive(Default)]
pub struct Machines {
    pub(crate) status: Option<DoorStatus>,
    /// The page is open, and followed.
    pub(crate) is_open: bool,
    pub(crate) page: Option<u64>,
    /// Whether one asks that nobody waited for.
    pub(crate) unasked: Option<u64>,
    pub(crate) asks: Option<DoorAsking>,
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

    /// The page opens or closes.
    fn show_machines(&mut self, is_open: bool) {
        let client = self.client();
        self.machines.is_open = is_open;
        self.machines.status = None;
        let before = self.machines.page.take();
        if let (Some(client), Some(page)) = (&client, before) {
            client.unsubscribe(page);
        }
        if is_open {
            self.machines.page = client.map(|client| client.subscribe(Topic::DoorPage));
        }
    }

    pub(crate) fn on_machines(&mut self, sub: u64, status: DoorStatus, cx: &mut Context<Self>) {
        if self.machines.page == Some(sub) {
            self.machines.status = Some(status);
        } else if self.machines.unasked == Some(sub) {
            let is_other = status.asking != self.machines.asks;
            self.machines.asks = status.asking;
            if is_other {
                cx.emit(crate::store::StoreEvent::MachineAsks);
            }
        }
        cx.notify();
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
    /// Asks whether to remove this one.
    removes: Option<String>,
    /// The invite as a picture, with what it says.
    picture: Option<(String, Arc<Image>)>,
    copied: bool,
    /// Until when nobody new may ask, and what redraws the page then.
    full: Option<(i64, gpui_kit::Task<()>)>,
    _subs: [Subscription; 2],
}

/// For the picture beside its name.
fn icon(kind: &str, is_phone: bool) -> IconName {
    match kind {
        _ if is_phone => IconName::Smartphone,
        "macBook" | "laptop" => IconName::Laptop,
        _ => IconName::Monitor,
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
    let words = super::selectable(words);
    div()
        .text_sm()
        .text_color(p.muted_foreground)
        .child(words)
        .into_any_element()
}

/// The six digits, in two groups (as they come: `154 480`).
fn digits(code: &str, p: &Palette) -> impl IntoElement + use<> {
    let digits: Vec<char> = code.chars().filter(|c| !c.is_whitespace()).collect();
    let half = digits.len() / 2;
    h_flex()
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

impl MachinesView {
    pub(super) fn new(store: &Entity<AppStore>, cx: &mut Context<Self>) -> Self {
        store.update(cx, |store, _| store.show_machines(true));
        MachinesView {
            _subs: [
                cx.observe(store, |_, _, cx| cx.notify()),
                cx.on_release(|this, cx| {
                    this.store.update(cx, |store, _| store.show_machines(false))
                }),
            ],
            store: store.clone(),
            just_came: Rc::default(),
            code: None,
            error: None,
            is_busy: false,
            removes: None,
            picture: None,
            copied: false,
            full: None,
        }
    }

    fn ask(&mut self, body: Request, cx: &mut Context<Self>) {
        (self.error, self.is_busy) = (None, true);
        let this = cx.weak_entity();
        self.store.update(cx, |store, cx| {
            store.request_result(body, cx, move |_, result, cx| {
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

    fn id_of(code: &str) -> RequestId {
        RequestId::from(format!("machine-{code}"))
    }

    /// Whether a key pressed this card's button that was meant for what was there before.
    fn ignores(&self, code: &str, pressed: &ClickEvent, cx: &App) -> bool {
        let now = cx.background_executor().now();
        matches!(pressed, ClickEvent::Keyboard(_))
            && (self.just_came.borrow_mut()).ignores_key(&Self::id_of(code), now)
    }

    /// A card that waits for the person.
    fn card(&self, code: &str, content: gpui_kit::Div, p: &Palette) -> AnyElement {
        let id = Self::id_of(code);
        let card = v_flex()
            .relative()
            .w_full()
            .p_5()
            .gap_4()
            .child(ink::sheet(p.foreground, p))
            .child(content.gap_4())
            .child(just_came::guard_among(self.just_came.clone(), &id));
        // (Its shadow falls outside.)
        let card = div().pt_2().pb_2().pr(px(4.)).child(card);
        opens(format!("machine-card-{code}"), card.into_any_element())
    }

    fn title(words: String) -> impl IntoElement {
        div()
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
                if this.ignores(&code, pressed, cx) {
                    return;
                }
                let code = code.clone();
                this.ask(Request::DoorAnswer { allow, code }, cx)
            })
        };
        let warning = if asking.is_over_ssh {
            Some("It has your login on this computer already. If you didn\u{2019}t just press Connect there, press Don\u{2019}t Allow.".to_owned())
        } else {
            let from = asking.unasked_from.as_ref();
            from.map(|name| format!("It is {name} on your Tailscale network."))
        };
        let content = v_flex()
            .child(Self::title(format!(
                "Does {} show this number?",
                asking.name
            )))
            .child(digits(&asking.code, p))
            .child(quiet(
                "Then it can open this computer\u{2019}s projects, work with its agents and answer their questions.",
                p,
            ))
            .children(warning.map(|words| {
                div()
                    .text_sm()
                    .child(super::selectable(words))
                    .debug_selector(|| "machine-warning".into())
            }))
            .children(Self::comes_along(status, p))
            .child(
                h_flex()
                    .gap_2()
                    .child(self.button("machine-no", "Don\u{2019}t Allow").outline().on_click(answer(false)))
                    .child(self.button("machine-yes", "Allow").primary().on_click(answer(true))),
            );
        self.card(&asking.code, content, p)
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
        let card = format!("{what}{shown}");
        let answer = |allow: bool| {
            let (card, code) = (card.clone(), shown.clone());
            cx.listener(move |this, pressed, _, cx| {
                if this.ignores(&card, pressed, cx) {
                    return;
                }
                let code = code.clone();
                this.ask(Request::DoorConfirm { allow, code }, cx)
            })
        };
        let no = |label| {
            self.button("machine-no", label)
                .outline()
                .on_click(answer(false))
        };
        let waits = |words: String| {
            h_flex()
                .gap_2()
                .items_center()
                .child(spinner::Spinner::new().small().color(p.muted_foreground))
                .child(Self::title(words))
        };
        let content = v_flex();
        let content = match (&new.problem, &new.code, new.has_said_yes) {
            (Some(why), _, _) => {
                content
                    .child(Self::title(format!("{name} isn\u{2019}t connected")))
                    .child(quiet(why.clone(), p))
                    .child(h_flex().child(no("OK")))
            }
            (None, Some(code), false) => {
                content
                    .child(Self::title(format!("Does {name} show this number?")))
                    .child(digits(code, p))
                    .child(quiet(
                        "Then each can open the other\u{2019}s projects and work with its agents. Press Allow on both.",
                        p,
                    ))
                    .children(Self::comes_along(status, p))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(no("Don\u{2019}t Allow"))
                            .child(self.button("machine-yes", "Allow").primary().on_click(answer(true))),
                    )
            }
            (None, Some(code), true) => {
                content
                    .child(waits(format!("Now press Allow on {name}")))
                    .child(digits(code, p))
                    .child(h_flex().child(no("Cancel")))
            }
            (None, None, _) => {
                content
                    .child(waits(format!("Connecting to {name}\u{2026}")))
                    .child(h_flex().child(no("Cancel")))
            }
        };
        self.card(&card, content, p)
    }

    fn button(&self, id: &'static str, label: &'static str) -> Button {
        Button::new(id)
            .small()
            .cursor_pointer()
            .label(label)
            .disabled(self.is_busy)
            .debug_selector(move || id.into())
    }

    fn line(
        kind: IconName,
        name: &str,
        state: Option<(String, bool)>,
        control: AnyElement,
        p: &Palette,
    ) -> AnyElement {
        h_flex()
            .min_h(px(52.))
            .py_2()
            .gap_3()
            .items_center()
            .border_b_1()
            .border_color(p.border.opacity(0.6))
            .child(
                Icon::new(kind)
                    .small()
                    .flex_none()
                    .text_color(p.muted_foreground),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .child(super::selectable(name.to_owned())),
                    )
                    .children(state.map(|(words, is_on)| {
                        h_flex()
                            .gap_1p5()
                            .items_center()
                            .text_xs()
                            .text_color(p.muted_foreground)
                            .when(is_on, |d| {
                                d.child(div().size(px(6.)).rounded_full().bg(p.success))
                            })
                            .child(div().min_w_0().child(words))
                    })),
            )
            .child(div().flex_none().child(control))
            .into_any_element()
    }

    /// How it stands with one that is connected, and whether it is there. What the person can mend comes first: the other may be in here
    /// and let nobody in itself.
    fn state(device: &DoorDevice, is_sharing: bool) -> (String, bool) {
        let machine = device.machine.as_ref();
        if let Some(why) = machine.and_then(|it| it.problem.clone()) {
            return (why, false);
        }
        match machine.map(|it| it.state) {
            Some(DoorMachineState::On) => ("Connected".into(), true),
            _ if device.is_here => ("Connected".into(), true),
            Some(DoorMachineState::Reaching) => ("Connecting\u{2026}".into(), false),
            Some(DoorMachineState::Away) => ("Not reachable".into(), false),
            _ if !is_sharing => ("Can\u{2019}t come in".into(), false),
            _ => (format!("Here {}", ago(device.last_seen * 1000)), false),
        }
    }

    fn device(
        &self,
        at: usize,
        device: &DoorDevice,
        is_sharing: bool,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = device.id.clone();
        let asks = self.removes.as_ref() == Some(&device.id);
        let control = if asks {
            h_flex()
                .gap_1()
                .child(
                    Button::new(("machine-keep", at))
                        .small()
                        .ghost()
                        .cursor_pointer()
                        .label("Cancel")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.removes = None;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new(("machine-removed", at))
                        .small()
                        .danger()
                        .cursor_pointer()
                        .label("Remove")
                        .debug_selector(move || format!("machine-removed-{at}"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.removes = None;
                            this.ask(Request::DoorRemove { id: id.clone() }, cx);
                        })),
                )
                .into_any_element()
        } else {
            Button::new(("machine-remove", at))
                .small()
                .ghost()
                .cursor_pointer()
                .label("Remove\u{2026}")
                .debug_selector(move || format!("machine-remove-{at}"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.removes = Some(id.clone());
                    cx.notify();
                }))
                .into_any_element()
        };
        let kind = device.machine.as_ref().map_or("", |it| it.kind.as_str());
        let state = Self::state(device, is_sharing);
        let kind = icon(kind, device.is_phone);
        Self::line(kind, &device.name, Some(state), control, p)
    }

    fn found(
        &self,
        at: usize,
        one: &DoorFound,
        waits: bool,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let kind = icon(&one.kind, false);
        let Some(sign) = one.sign.clone() else {
            let state = Some(("Open Aere there first".to_owned(), false));
            return Self::line(kind, &one.name, state, div().into_any_element(), p);
        };
        let connect = Button::new(("machine-connect", at))
            .small()
            .outline()
            .cursor_pointer()
            .label("Connect")
            .disabled(self.is_busy || waits)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.ask(Request::DoorConnect { to: sign.clone() }, cx)
            }))
            .debug_selector(move || format!("machine-connect-{at}"));
        Self::line(kind, &one.name, None, connect.into_any_element(), p)
    }

    /// For a phone's camera.
    fn invite(&mut self, invite: &str) -> AnyElement {
        if self.picture.as_ref().is_none_or(|(of, _)| of != invite) {
            self.picture = qr_svg(invite).map(|svg| {
                let picture = Image::from_bytes(ImageFormat::Svg, svg);
                (invite.to_owned(), Arc::new(picture))
            });
            self.copied = false;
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
            return h_flex()
                .pt_2()
                .ml(px(-8.))
                .child(
                    Button::new("machine-code")
                        .small()
                        .ghost()
                        .cursor_pointer()
                        .label("It Doesn\u{2019}t Show Up\u{2026}")
                        .on_click(cx.listener(|this, _, window, cx| this.wants_code(window, cx))),
                )
                .into_any_element();
        };
        let row = h_flex()
            .pt_3()
            .gap_2()
            .child(div().flex_1().child(Input::new(field).small()))
            .child(
                self.button("machine-code-connect", "Connect")
                    .outline()
                    .on_click(cx.listener(|this, _, window, cx| this.connect(window, cx))),
            );
        let copy = invite.cloned().map(|invite| {
            Button::new("machine-copy")
                .small()
                .ghost()
                .cursor_pointer()
                .icon(if self.copied {
                    IconName::Check
                } else {
                    IconName::Copy
                })
                .label("Copy this computer\u{2019}s code")
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(invite.clone()));
                    this.copied = true;
                    cx.notify();
                }))
        });
        let rows = v_flex()
            .gap_2()
            .child(row)
            .child(h_flex().ml(px(-8.)).children(copy));
        opens("machine-code-row", rows.into_any_element())
    }

    fn wants_code(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let field = cx
            .new(|cx| InputState::new(window, cx).placeholder("The other computer\u{2019}s code"));
        field.update(cx, |field, cx| field.focus(window, cx));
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
            return v_flex();
        };
        let heading = |words: &str| super::web::heading(words, "", &p);
        let trouble = |words: String| {
            div()
                .pt_3()
                .text_sm()
                .text_color(p.danger)
                .child(super::selectable(words))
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
        let mut page = v_flex().children(problems.chain(full).map(trouble));
        if let Some(new) = &status.connecting {
            page = page.child(self.connecting(new, &status, &p, cx));
        }
        if let Some(asking) = &status.asking {
            page = page.child(self.asking(asking, &status, &p, cx));
        }
        if !status.devices.is_empty() {
            let share = Switch::new("machine-share")
                .checked(status.is_sharing)
                .on_click(cx.listener(|this, on: &bool, _, cx| {
                    this.ask(Request::DoorShare { on: *on }, cx)
                }));
            page = page
                .child(super::row(
                    "Let your devices in",
                    "",
                    share.into_any_element(),
                    &p,
                ))
                .children(
                    (status.devices.iter().enumerate())
                        .map(|(at, one)| self.device(at, one, status.is_sharing, &p, cx)),
                );
        }
        if let Some(invite) = &status.invite {
            page = page
                .child(heading("Add an iPhone"))
                .child(self.invite(invite));
        }
        page = page.child(heading("Add a computer"));
        if status.found.is_empty() {
            page = page.child(
                div()
                    .py_2()
                    .child(quiet("Looking for your other computers\u{2026}", &p)),
            );
        }
        // One at a time.
        let connects = |it: &DoorConnecting| it.problem.is_none();
        let waits = status.connecting.as_ref().is_some_and(connects) || status.asking.is_some();
        let found = status.found.iter().enumerate();
        page.children(found.map(|(at, one)| self.found(at, one, waits, &p, cx)))
            .child(self.code_row(status.invite.as_ref(), cx))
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
