// Changed for Aere Agents: new here.
//! Settings ▸ Agents ▸ Your own keys: the services whose models the person pays for with a key of their own, and a server of theirs. The engine
//! checks a key with its service and keeps it (`loft-core/src/keys.rs`); none comes back from it, and a typed one is gone from here with its card.

use super::agent_row::{HERE, question};
use crate::agent_setup::opens;
use crate::buttons::{self, Fits as _};
use crate::ink;
use crate::store::AppStore;
use crate::theme::Palette;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{Disableable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FontWeight, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, Styled as _, Subscription, Window, div,
    prelude::FluentBuilder as _, px, relative,
};
use loft_protocol::{
    KeyAnswer, KeyChange, KeyCheck, KeyService, LocalServer, Request, Response, SecretString,
    ServiceKey, ServiceKeys,
};
use std::collections::HashSet;

const SERVICES: [KeyService; 5] = [
    KeyService::OpenRouter,
    KeyService::Anthropic,
    KeyService::OpenAi,
    KeyService::Gemini,
    KeyService::Local,
];
/// How much of the table each column takes: the service, its key or address, who uses it, whether it works.
const COLUMNS: [f32; 4] = [0.27, 0.31, 0.16, 0.26];
const MENU: f32 = 44.;
const ROW: f32 = 42.;

fn service_name(service: KeyService) -> &'static str {
    match service {
        KeyService::OpenRouter => "OpenRouter",
        KeyService::Anthropic => "Anthropic",
        KeyService::OpenAi => "OpenAI",
        KeyService::Gemini => "Google Gemini",
        KeyService::Local => "Local model",
    }
}

/// Who a key is checked with.
fn company(service: KeyService) -> &'static str {
    match service {
        KeyService::Gemini => "Google",
        _ => service_name(service),
    }
}

fn key_hint(service: KeyService) -> &'static str {
    match service {
        KeyService::OpenRouter => "Paste a key (it starts with sk-or-)",
        KeyService::Anthropic => "Paste a key (it starts with sk-ant-)",
        KeyService::OpenAi => "Paste a key (it starts with sk-)",
        KeyService::Gemini | KeyService::Local => "Paste a key",
    }
}

fn server_name(server: LocalServer) -> &'static str {
    match server {
        LocalServer::Ollama => "Ollama",
        LocalServer::LmStudio => "LM Studio",
        LocalServer::Other => "OpenAI-style server",
    }
}

/// Where it answers, unless the person changed that.
fn usual_address(server: LocalServer) -> &'static str {
    match server {
        LocalServer::Ollama => "http://127.0.0.1:11434",
        LocalServer::LmStudio => "http://127.0.0.1:1234",
        LocalServer::Other => "",
    }
}

fn row_name(row: &ServiceKey) -> &'static str {
    match (row.service, row.server) {
        (KeyService::Local, Some(server)) => server_name(server),
        (KeyService::OpenRouter, _) if !row.is_connected => "OpenRouter (your key)",
        (service, _) => service_name(service),
    }
}

/// What came of the last look at it, and whether that is good, bad or neither.
fn said_of(row: &ServiceKey) -> (String, Option<bool>) {
    match row.check {
        KeyCheck::Unknown => ("—".into(), None),
        KeyCheck::Works => ("✓ Works".into(), Some(true)),
        KeyCheck::Models(1) => ("✓ 1 model found".into(), Some(true)),
        KeyCheck::Models(count) => (format!("✓ {count} models found"), Some(true)),
        KeyCheck::Refused if row.is_connected => ("Sign-in was refused".into(), Some(false)),
        KeyCheck::Refused => ("Key was refused".into(), Some(false)),
        KeyCheck::NotRunning => ("Not running".into(), Some(false)),
        KeyCheck::Problem => ("Couldn\u{2019}t check".into(), None),
    }
}

fn asked_before_removing(row: &ServiceKey) -> String {
    let name = row_name(row);
    match row.service {
        KeyService::OpenRouter if row.is_connected => {
            "Remove OpenRouter? OpenCode can\u{2019}t use it until you connect it again in your browser."
                .into()
        }
        KeyService::Local => format!(
            "Remove {name}? OpenCode stops using this address. Nothing changes on the server itself."
        ),
        service => {
            let name = service_name(service);
            format!(
                "Remove the {name} key? It goes from {HERE}, and Aere can\u{2019}t show it again. OpenCode stops using it."
            )
        }
    }
}

/// What the card is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Adds {
    Key(KeyService),
    Address(LocalServer),
    /// In the browser.
    OpenRouter,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Busy {
    Checking,
    /// The person is on OpenRouter's page.
    Waiting,
}

struct Card {
    adds: Adds,
    is_change: bool,
    /// The key, or the address.
    field: Entity<InputState>,
    /// The key of an address, which needn't have one.
    key: Entity<InputState>,
    busy: Option<Busy>,
    /// Why nothing was kept, and whether the person may keep it all the same.
    problem: Option<(String, bool)>,
    _fields: [Subscription; 2],
}

impl Card {
    fn title(&self) -> String {
        match self.adds {
            Adds::OpenRouter => "Connect OpenRouter".into(),
            Adds::Key(service) if self.is_change => {
                format!("Change your {} key", service_name(service))
            }
            Adds::Key(service) => format!("Add {}", service_name(service)),
            Adds::Address(_) if self.is_change => "Change the address".into(),
            Adds::Address(LocalServer::Other) => "Add an OpenAI-style address".into(),
            Adds::Address(server) => format!("Add {}", server_name(server)),
        }
    }

    fn words(&self) -> String {
        match self.adds {
            Adds::OpenRouter => {
                "Makes a key for Aere in your browser: $10 limit, expires in 30 days.".into()
            }
            Adds::Key(service) => {
                let company = company(service);
                format!("Checked with {company}, then kept on {HERE}.")
            }
            Adds::Address(LocalServer::Other) => {
                format!("A key is sent only over https or to {HERE}.")
            }
            Adds::Address(_) if self.is_change => String::new(),
            Adds::Address(_) => {
                format!("Found on {HERE}.")
            }
        }
    }

    fn has_key_field(&self) -> bool {
        self.adds == Adds::Address(LocalServer::Other)
    }
}

pub(crate) struct KeysView {
    store: Entity<AppStore>,
    card: Option<Card>,
    /// Which one the person is asked about before it goes.
    asks: Option<KeyService>,
    checking: HashSet<KeyService>,
    /// Counts what was begun: an answer to something that was given up says nothing.
    round: u64,
    is_asking: bool,
    _store: Subscription,
    _gone: Subscription,
}

impl KeysView {
    pub(crate) fn new(store: &Entity<AppStore>, cx: &mut Context<Self>) -> Self {
        // The page or its window goes: what was typed isn't kept by a check that still runs.
        let _gone = cx.on_release(|view, cx| {
            if view.card.as_ref().is_some_and(|card| card.busy.is_some()) {
                let change = KeyChange::Cancel;
                view.store.update(cx, |store, cx| {
                    store.request_result(Request::ChangeKeys { change }, cx, |_, _, _| {})
                });
            }
        });
        let mut view = KeysView {
            _gone,
            _store: cx.observe(store, |_, _, cx| cx.notify()),
            store: store.clone(),
            card: None,
            asks: None,
            checking: HashSet::new(),
            round: 0,
            is_asking: false,
        };
        view.looks(cx);
        view
    }

    /// Asks which there are. The engine looks at the addresses, and for servers on this computer, meanwhile.
    pub(crate) fn looks(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.is_asking, true) {
            return;
        }
        self.asks_engine(Request::ServiceKeys, cx, |view, answer, cx| {
            view.is_asking = false;
            if let Ok(Response::ServiceKeys { keys }) = answer {
                view.knows(keys, cx);
            }
        });
    }

    fn asks_engine(
        &self,
        body: Request,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Result<Response, loft_protocol::ErrorBody>, &mut Context<Self>)
        + 'static,
    ) {
        let here = cx.entity().downgrade();
        self.store.update(cx, |store, cx| {
            store.request_result(body, cx, move |_, answer, cx| {
                // (Outside the store's own change: what comes of it reads the store.)
                cx.defer(move |cx| {
                    let _ = here.update(cx, |view, cx| then(view, answer, cx));
                });
            })
        });
    }

    fn knows(&mut self, keys: ServiceKeys, cx: &mut Context<Self>) {
        self.store.update(cx, |store, cx| {
            store.agent_setups.keys = Some(keys);
            cx.notify();
        });
    }

    fn kept(&self, service: KeyService, cx: &App) -> Option<ServiceKey> {
        let keys = self.store.read(cx).agent_setups.keys.as_ref()?;
        keys.kept.iter().find(|row| row.service == service).cloned()
    }

    // MARK: The card

    fn opens_card(
        &mut self,
        adds: Adds,
        is_change: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.closes_card(cx);
        self.asks = None;
        let kept = self.kept(KeyService::Local, cx).filter(|_| is_change);
        let (hint, typed, is_secret) = match adds {
            Adds::Key(service) => (key_hint(service), String::new(), true),
            Adds::OpenRouter => ("", String::new(), true),
            Adds::Address(server) => {
                let known = kept.as_ref().map(|row| row.shown.clone());
                let address = known.unwrap_or_else(|| usual_address(server).into());
                ("http://127.0.0.1:11434", address, false)
            }
        };
        let field = cx.new(|cx| {
            let mut field = InputState::new(window, cx).placeholder(hint);
            field.set_value(typed, window, cx);
            field.masked(is_secret)
        });
        let has_kept_key = kept.is_some_and(|row| row.has_key);
        let key = cx.new(|cx| {
            let hint = match has_kept_key {
                true => "Saved key kept for this address (type to replace)",
                false => "Key, if the server wants one (optional)",
            };
            InputState::new(window, cx).placeholder(hint).masked(true)
        });
        let follows = |field: &Entity<InputState>, window: &mut Window, cx: &mut Context<Self>| {
            cx.subscribe_in(field, window, |view, _, event, _, cx| match event {
                InputEvent::PressEnter { .. } => view.adds(false, cx),
                InputEvent::Change => {
                    if let Some(card) = &mut view.card
                        && card.busy.is_none()
                        && card.problem.take().is_some()
                    {
                        cx.notify();
                    }
                }
                _ => {}
            })
        };
        let _fields = [follows(&field, window, cx), follows(&key, window, cx)];
        if adds != Adds::OpenRouter {
            field.update(cx, |field, cx| field.focus(window, cx));
        }
        self.card = Some(Card {
            adds,
            is_change,
            field,
            key,
            busy: None,
            problem: None,
            _fields,
        });
        cx.notify();
    }

    /// Nothing of it is kept, also of what the engine still checks for it.
    pub(crate) fn closes_card(&mut self, cx: &mut Context<Self>) {
        let Some(card) = self.card.take() else { return };
        self.round += 1;
        if card.busy.is_some() {
            let change = KeyChange::Cancel;
            // (It may just have been kept.)
            self.asks_engine(Request::ChangeKeys { change }, cx, |view, _, cx| {
                view.looks(cx);
            });
        }
        cx.notify();
    }

    /// The card's button, or Return. `anyway`: also if the service can't be asked.
    fn adds(&mut self, anyway: bool, cx: &mut Context<Self>) {
        let Some(card) = &mut self.card else { return };
        if card.busy.is_some() {
            return;
        }
        let typed = card.field.read(cx).value().trim().to_owned();
        let change = match card.adds {
            Adds::OpenRouter => KeyChange::Connect,
            Adds::Key(service) => KeyChange::Key {
                service,
                key: SecretString::new(typed),
                anyway,
            },
            Adds::Address(server) => {
                let key = card.key.read(cx).value().trim().to_owned();
                // (Empty, the one that is kept stays; without one there is none.)
                let key = Some(key).filter(|key| !key.is_empty());
                KeyChange::Address {
                    server,
                    address: typed,
                    key: key.map(SecretString::new),
                    anyway,
                }
            }
        };
        card.problem = None;
        card.busy = Some(match card.adds {
            Adds::OpenRouter => Busy::Waiting,
            _ => Busy::Checking,
        });
        self.changes(change, cx);
        cx.notify();
    }

    fn changes(&mut self, change: KeyChange, cx: &mut Context<Self>) {
        let round = self.round;
        self.asks_engine(
            Request::ChangeKeys { change },
            cx,
            move |view, answer, cx| {
                if view.round != round {
                    return;
                }
                let (why, may_anyway) = match answer {
                    Ok(Response::KeysChanged { answer }) => match answer {
                        KeyAnswer::Done { keys } => {
                            // (It is over: there is nothing left to call off.)
                            view.card = None;
                            view.knows(keys, cx);
                            return;
                        }
                        KeyAnswer::Page { page } => {
                            // (Who has it could bring a key of their own.)
                            if crate::file_links::opens_outside(&page) {
                                super::web::open_secret_link(cx, &page);
                            }
                            return view.changes(KeyChange::Connected, cx);
                        }
                        KeyAnswer::Not { why, may_anyway } => (why, may_anyway),
                    },
                    Ok(_) => return,
                    Err(err) => (err.message, false),
                };
                if let Some(card) = &mut view.card {
                    (card.busy, card.problem) = (None, Some((why, may_anyway)));
                }
                cx.notify();
            },
        );
    }

    // MARK: A row

    fn checks(&mut self, service: KeyService, cx: &mut Context<Self>) {
        if !self.checking.insert(service) {
            return;
        }
        let change = KeyChange::Check { service };
        self.asks_engine(
            Request::ChangeKeys { change },
            cx,
            move |view, answer, cx| {
                view.checking.remove(&service);
                view.hears(answer, cx);
            },
        );
        cx.notify();
    }

    fn removes(&mut self, service: KeyService, cx: &mut Context<Self>) {
        self.asks = None;
        let change = KeyChange::Remove { service };
        self.asks_engine(Request::ChangeKeys { change }, cx, |view, answer, cx| {
            view.hears(answer, cx)
        });
        cx.notify();
    }

    /// What came of something that was done to a row.
    fn hears(
        &mut self,
        answer: Result<Response, loft_protocol::ErrorBody>,
        cx: &mut Context<Self>,
    ) {
        let why = match answer {
            Ok(Response::KeysChanged { answer }) => match answer {
                KeyAnswer::Done { keys } => return self.knows(keys, cx),
                KeyAnswer::Not { why, .. } => why,
                KeyAnswer::Page { .. } => return,
            },
            Ok(_) => return,
            Err(err) => err.message,
        };
        self.store.update(cx, |store, cx| store.fail(why, cx));
        cx.notify();
    }

    fn change(&mut self, service: KeyService, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.kept(service, cx) else {
            return;
        };
        let adds = match (service, row.server) {
            (KeyService::Local, server) => Adds::Address(server.unwrap_or(LocalServer::Other)),
            (KeyService::OpenRouter, _) => self.openrouter(cx),
            _ => Adds::Key(service),
        };
        self.opens_card(adds, true, window, cx);
    }

    /// Its page comes back to the engine's computer: from another one a key is pasted instead.
    fn openrouter(&self, cx: &App) -> Adds {
        match self.store.read(cx).is_elsewhere() {
            true => Adds::Key(KeyService::OpenRouter),
            false => Adds::OpenRouter,
        }
    }

    // MARK: Drawing

    fn add_menu(&self, mut menu: PopupMenu, cx: &mut Context<Self>) -> PopupMenu {
        let Some(keys) = self.store.read(cx).agent_setups.keys.clone() else {
            return menu;
        };
        let here = cx.entity();
        let item = |label: String, adds: Adds| {
            let here = here.clone();
            PopupMenuItem::new(label).on_click(move |_, window, cx| {
                here.update(cx, |view, cx| view.opens_card(adds, false, window, cx))
            })
        };
        let is_free = |service: &KeyService| !keys.kept.iter().any(|row| row.service == *service);
        let mut is_empty = true;
        for service in SERVICES.into_iter().filter(is_free) {
            is_empty = false;
            if service == KeyService::Local {
                for server in &keys.found {
                    let label = format!("{} — found on {HERE}", server_name(*server));
                    menu = menu.item(item(label, Adds::Address(*server)));
                }
                let label = "Other (an OpenAI-style address)…".to_owned();
                menu = menu.item(item(label, Adds::Address(LocalServer::Other)));
                continue;
            }
            let adds = match service {
                KeyService::OpenRouter => self.openrouter(cx),
                _ => Adds::Key(service),
            };
            let label = match adds {
                Adds::OpenRouter => "OpenRouter (connect in your browser)…".to_owned(),
                _ => format!("{} (paste a key)…", service_name(service)),
            };
            menu = menu.item(item(label, adds));
        }
        match is_empty {
            true => menu.item(PopupMenuItem::new("Every service is added").disabled(true)),
            false => menu,
        }
    }

    fn row_menu(service: KeyService, menu: PopupMenu, here: Entity<Self>) -> PopupMenu {
        let label = match service {
            KeyService::OpenRouter => "Connect again…",
            KeyService::Local => "Change address…",
            _ => "Change key…",
        };
        let (changes, checks, removes) = (here.clone(), here.clone(), here);
        menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
            changes.update(cx, |view, cx| view.change(service, window, cx))
        }))
        .item(
            PopupMenuItem::new("Check again")
                .on_click(move |_, _, cx| checks.update(cx, |view, cx| view.checks(service, cx))),
        )
        .separator()
        .item(PopupMenuItem::new("Remove…").on_click(move |_, _, cx| {
            removes.update(cx, |view, cx| {
                view.asks = Some(service);
                cx.notify();
            })
        }))
    }

    /// `look`: one of [`buttons`].
    fn button(
        look: fn(&'static str) -> Button,
        id: &'static str,
        label: impl Into<SharedString>,
    ) -> Button {
        let button = look(id).on_row().label(label);
        button.debug_selector(move || id.into())
    }

    fn card(&self, card: &Card, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let is_idle = card.busy.is_none();
        let input = |field: &Entity<InputState>| {
            let input = Input::new(field).disabled(!is_idle);
            div().w_full().h(px(32.)).child(input)
        };
        let (does, words) = (card.adds, card.words());
        let label = match does {
            Adds::OpenRouter => "Connect",
            _ => "Check and add",
        };
        let adds = Self::button(buttons::main, "keys-add-it", label);
        let adds = adds.disabled(!is_idle);
        let cancels = Self::button(buttons::soft, "keys-cancel", "Cancel");
        let anyway = is_idle && card.problem.as_ref().is_some_and(|(_, may)| *may);
        let anyway = anyway.then(|| Self::button(buttons::bare, "keys-anyway", "Save anyway"));
        let buttons =
            h_flex()
                .justify_end()
                .gap(px(buttons::GAP))
                .children(anyway.map(|button| {
                    button.on_click(cx.listener(|view, _, _, cx| view.adds(true, cx)))
                }))
                .child(div().flex_1())
                .child(cancels.on_click(cx.listener(|view, _, _, cx| view.closes_card(cx))))
                .child(adds.on_click(cx.listener(|view, _, _, cx| view.adds(false, cx))));
        let fields = v_flex()
            .w_full()
            .min_w_0()
            .gap(px(6.))
            .when(does != Adds::OpenRouter, |d| d.child(input(&card.field)))
            .when(card.has_key_field(), |d| d.child(input(&card.key)));
        let status = card.busy.map(|busy| match busy {
            Busy::Checking => "Checking…",
            Busy::Waiting => "Waiting for the browser… finish connecting there.",
        });
        div()
            .relative()
            .text_size(px(12.))
            .child(ink::sheet(p.foreground, p))
            .debug_selector(|| "keys-card".into())
            .on_key_down(cx.listener(|view, event: &gpui_kit::KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    view.closes_card(cx);
                }
            }))
            .child(
                v_flex()
                    .relative()
                    .p(px(14.))
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(card.title()),
                    )
                    .when(!words.is_empty(), |d| {
                        d.child(div().text_color(p.muted_foreground).child(words))
                    })
                    .child(fields)
                    .children(status.map(|words| div().text_color(p.muted_foreground).child(words)))
                    .children(card.problem.as_ref().map(|(why, _)| {
                        div()
                            .debug_selector(|| "keys-problem".into())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.danger)
                            .child(super::selectable(why.clone()))
                    }))
                    .child(buttons.pt(px(6.))),
            )
            .into_any_element()
    }

    fn row(&self, row: &ServiceKey, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let service = row.service;
        let (words, good) = match self.checking.contains(&service) {
            true => ("Checking…".to_owned(), None),
            false => said_of(row),
        };
        let [name, value, used_by, status] =
            COLUMNS.map(|share| div().w(relative(share)).pr(px(10.)).truncate());
        let shown = match row.is_connected {
            true => "Connected".to_owned(),
            false => row.shown.clone(),
        };
        let here = cx.entity();
        let id = SharedString::from(format!("keys-menu-{}", service_name(service)));
        let named = id.clone();
        let menu = buttons::flat(id, cx)
            .label("⋯")
            .debug_selector(move || named.into())
            .dropdown_menu(move |menu, _, _| Self::row_menu(service, menu, here.clone()));
        let said = format!("{} {shown}: {words}", row_name(row));
        let line = h_flex()
            .debug_selector(move || said)
            .h(px(ROW))
            .items_center()
            .border_t_1()
            .border_color(p.border)
            .text_size(px(12.))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        name.text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(row_name(row)),
                    )
                    .child(
                        value
                            .when(service != KeyService::Local, |d| {
                                d.font_family(p.mono.clone())
                            })
                            .child(super::selectable(shown)),
                    )
                    .child(used_by.text_color(p.muted_foreground).child("OpenCode"))
                    .child(
                        status
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(match good {
                                Some(true) => p.foreground,
                                Some(false) => p.danger,
                                None => p.muted_foreground,
                            })
                            .child(words),
                    ),
            )
            .child(h_flex().flex_none().w(px(MENU)).justify_end().child(menu));
        let asked = (self.asks == Some(service)).then(|| {
            let no = cx.listener(|view, _, _, cx| {
                view.asks = None;
                cx.notify();
            });
            let yes = cx.listener(move |view, _, _, cx| view.removes(service, cx));
            let words = asked_before_removing(row);
            let presses = (Box::new(no) as _, Box::new(yes) as _);
            let asked = question("keys-asks", words, "Remove", presses, p);
            div().pb_2().child(opens("keys-asks", asked))
        });
        v_flex().child(line).children(asked).into_any_element()
    }
}

impl Render for KeysView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        let keys = self.store.read(cx).agent_setups.keys.clone();
        let is_known = keys.is_some();
        let rows = keys.map(|keys| keys.kept).unwrap_or_default();
        let here = cx.entity().downgrade();
        let add = Self::button(buttons::main, "keys-add", "+ Add a service")
            .disabled(!is_known)
            .dropdown_menu(move |menu, _, cx| match here.upgrade() {
                Some(here) => here.update(cx, |view, cx| view.add_menu(menu, cx)),
                None => menu,
            });
        let card = self.card.as_ref().map(|card| self.card(card, &p, cx));
        let titles = ["Service", "Key or address", "Used by", "Status"];
        let titles = COLUMNS.iter().zip(titles).map(|(share, title)| {
            let column = div().w(relative(*share)).pr(px(10.)).truncate();
            column.child(title)
        });
        let has_rows = !rows.is_empty();
        let rows: Vec<_> = rows.iter().map(|row| self.row(row, &p, cx)).collect();
        v_flex()
            .w_full()
            .gap_2()
            .text_size(px(12.))
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(p.muted_foreground)
                            .child(format!("For OpenCode. Kept on {HERE}.")),
                    )
                    .child(add),
            )
            .children(card.map(|card| div().pb_1().child(opens("keys-card", card))))
            .when(is_known && !has_rows, |d| {
                d.child(div().text_color(p.muted_foreground).child("No keys yet."))
            })
            .when(has_rows, |d| {
                d.child(
                    v_flex()
                        .child(
                            h_flex()
                                .pr(px(MENU))
                                .pb_1()
                                .text_size(px(11.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.muted_foreground)
                                .children(titles),
                        )
                        .children(rows),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_says_what_came_of_the_last_look() {
        let row = |service, is_connected, check| ServiceKey {
            service,
            server: (service == KeyService::Local).then_some(LocalServer::Ollama),
            shown: "sk-…".into(),
            is_connected,
            has_key: false,
            check,
        };
        use KeyService::{Anthropic, Local, OpenRouter};
        for (row, name, words) in [
            (row(Anthropic, false, KeyCheck::Unknown), "Anthropic", "—"),
            (
                row(Anthropic, false, KeyCheck::Refused),
                "Anthropic",
                "Key was refused",
            ),
            (
                row(OpenRouter, true, KeyCheck::Refused),
                "OpenRouter",
                "Sign-in was refused",
            ),
            (
                row(OpenRouter, false, KeyCheck::Works),
                "OpenRouter (your key)",
                "✓ Works",
            ),
            (
                row(Local, false, KeyCheck::Models(1)),
                "Ollama",
                "✓ 1 model found",
            ),
            (
                row(Local, false, KeyCheck::Models(12)),
                "Ollama",
                "✓ 12 models found",
            ),
            (
                row(Local, false, KeyCheck::NotRunning),
                "Ollama",
                "Not running",
            ),
            (
                row(Local, false, KeyCheck::Problem),
                "Ollama",
                "Couldn\u{2019}t check",
            ),
        ] {
            assert_eq!((row_name(&row), &*said_of(&row).0), (name, words));
        }
    }
}
