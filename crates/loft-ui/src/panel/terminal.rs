// Changed for Aere Agents.
//! Terminal pane: a Ghostty-backed `TerminalView` (loft-terminal) wired to a
//! daemon-owned PTY (ADR-0007). Output streams in from the daemon (with the
//! scrollback replayed on (re)subscribe); keystrokes and resizes go back.

use crate::command_text;
use crate::press::ClaimsPress as _;
use crate::reader::Says as _;
use crate::store::{AppStore, request_in};
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AppContext as _, ClipboardItem, Context, Entity, Focusable as _, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _,
    Subscription, Task, Window, div, prelude::FluentBuilder as _, px, relative,
};
use loft_protocol::{FsRoot, Request, Response, TerminalId};
use loft_terminal::{TerminalEvent, TerminalView};
use std::time::Duration;
use web_time::Instant;

pub struct TerminalPane {
    store: Entity<AppStore>,
    root: FsRoot,
    /// Daemon reattach key (one main shell per thread).
    key: String,
    pub view: Entity<TerminalView>,
    pub id: Option<TerminalId>,
    opening: bool,
    size: (u16, u16),
    /// How large it is on the device that uses it.
    elsewhere: Option<(u16, u16)>,
    /// The person went into it before it was open.
    is_entered: bool,
    exited: Option<i32>,
    title: Option<String>,
    /// The project action this shell runs (its key says): the tab's name.
    action: Option<String>,
    /// A command to type into the shell the next time one is opened.
    run: Option<String>,
    /// In which of the folders that the thread works on together.
    folder: Option<String>,
    error: Option<String>,
    /// Last shown without the right to a terminal (a browser session with
    /// terminals off); opens its shell once that changes.
    blocked: bool,
    /// What the program wants on the clipboard.
    offer: Option<Offer>,
    _subs: Vec<Subscription>,
}

/// A text the program running here offers for the clipboard: copied only
/// when the person presses the button that shows it.
struct Offer {
    text: String,
    since: Instant,
    /// Takes the offer away after [`OFFER_SHOWN`].
    _timeout: Task<()>,
}

const OFFER_SHOWN: Duration = Duration::from_secs(20);

/// A press this soon after the text changed may have been meant for what
/// was there before.
const OFFER_SETTLES: Duration = Duration::from_millis(500);

/// The start of an offered text, on one line, and how many more lines there
/// are.
fn offer_label(text: &str) -> (String, Option<String>) {
    let (first, more) = match text.split_once('\n') {
        Some((first, rest)) => (first, rest.split('\n').count()),
        None => (text, 0),
    };
    let more = match more {
        0 => None,
        1 => Some("1 more line".to_owned()),
        n => Some(format!("{n} more lines")),
    };
    (command_text::line(first.trim_end_matches('\r'), 48), more)
}

/// The terminal's selection, asked to go into the thread's message
/// ("Add Selection to Message").
pub struct AddToMessage(pub String);

impl gpui_kit::EventEmitter<AddToMessage> for TerminalPane {}

impl TerminalPane {
    pub fn new(
        store: Entity<AppStore>,
        root: FsRoot,
        key: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let view = cx.new(|cx| TerminalView::new(window, cx));
        let sub = cx.subscribe(&view, |this, _, event, cx| this.on_view_event(event, cx));
        let focus = view.focus_handle(cx);
        let focused = cx.on_focus(&focus, window, |this, _, cx| this.enter(cx));
        let action = loft_protocol::action_of_terminal_key(&key).map(str::to_owned);
        Self {
            store,
            root,
            action,
            run: None,
            folder: None,
            key,
            view,
            id: None,
            opening: false,
            size: (0, 0),
            elsewhere: None,
            is_entered: false,
            exited: None,
            title: None,
            error: None,
            blocked: false,
            offer: None,
            _subs: vec![sub, focused],
        }
    }

    fn on_view_event(&mut self, event: &TerminalEvent, cx: &mut Context<Self>) {
        match event {
            TerminalEvent::Input(bytes) => {
                if self.exited.is_some() {
                    // "Press Enter to restart" after the shell exits.
                    if bytes.as_slice() == b"\r" {
                        self.restart(cx);
                    }
                } else {
                    // (What is typed says by itself that the person is here.)
                    self.take_size(true, cx);
                    self.write(bytes, false, cx);
                }
            }
            // (Used on another device, that one answers.)
            TerminalEvent::Answer(bytes) => {
                if self.exited.is_none() && !self.view.read(cx).follows_size() {
                    self.write(bytes, true, cx);
                }
            }
            TerminalEvent::Resize { cols, rows, .. } => {
                self.size = (*cols, *rows);
                match &self.id {
                    Some(_) => self.send_size(false, cx),
                    // Open once we know the real size.
                    None if !self.opening => self.open(cx),
                    None => {}
                }
            }
            TerminalEvent::TitleChanged(title) => {
                self.title = Some(title.clone());
                cx.notify();
            }
            TerminalEvent::Bell => {}
            TerminalEvent::CopyOffered(text) => self.offered(text, cx),
            // For the composer of the thread this shell belongs to.
            TerminalEvent::AddToMessage(text) => cx.emit(AddToMessage(text.clone())),
            TerminalEvent::OpenUrl(url) => {
                // Local dev servers open next to the chat; the rest in the
                // default browser.
                let local = [
                    "http://localhost",
                    "http://127.0.0.1",
                    "http://0.0.0.0",
                    "https://localhost",
                ]
                .iter()
                .any(|p| url.starts_with(p));
                if local {
                    let url = url.clone();
                    self.store.update(cx, |_, cx| {
                        cx.emit(crate::store::StoreEvent::Browse { url })
                    });
                } else if url.starts_with("file://") {
                    // A file: shown in the side panel, never handed to the
                    // system (which would run a program or a script).
                    if let FsRoot::Thread(thread) = &self.root {
                        let thread = thread.clone();
                        let cwd = self
                            .store
                            .read(cx)
                            .thread_cwd(&thread, cx)
                            .unwrap_or_default();
                        if let Some(open) = crate::file_links::link_file_target(url, &cwd) {
                            self.store.update(cx, |s, cx| s.open_file(thread, open, cx));
                        }
                    }
                } else {
                    crate::file_links::open_outside(url, cx);
                }
            }
        }
    }

    fn write(&self, bytes: &[u8], is_answer: bool, cx: &mut Context<Self>) {
        if let Some(id) = &self.id {
            let input = Request::TerminalInput {
                id: id.clone(),
                data: bytes.to_vec().into(),
                is_answer,
            };
            self.send(input, cx);
        }
    }

    /// The person went into it here. The daemon hears that also when no device
    /// uses it: one whose line is gone for a moment comes back by itself, and
    /// takes it from nobody.
    fn enter(&mut self, cx: &mut Context<Self>) {
        // (Said once it is open.)
        self.is_entered = self.id.is_none();
        if self.view.read(cx).follows_size() {
            self.take_size(true, cx);
        } else {
            self.send_size(true, cx);
        }
    }

    fn send_size(&self, is_taken: bool, cx: &mut Context<Self>) {
        let (cols, rows) = self.size;
        if let Some(id) = self.id.clone()
            && cols > 0
        {
            let resize = Request::TerminalResize {
                id,
                cols,
                rows,
                is_taken,
            };
            self.send(resize, cx);
        }
    }

    /// `is_taken`: the person went into it. Else the window has its own size
    /// again by itself, unless a device uses it by then.
    fn take_size(&mut self, is_taken: bool, cx: &mut Context<Self>) {
        if !self.view.read(cx).follows_size() {
            return;
        }
        self.elsewhere = None;
        let size = self.view.update(cx, |view, cx| view.take_size(cx));
        if let Some(size) = size {
            self.size = size;
            self.send_size(is_taken, cx);
        }
    }

    /// Whether another device uses it, and how large it is there.
    fn follow(&mut self, elsewhere: Option<(u16, u16)>, cx: &mut Context<Self>) {
        match elsewhere {
            Some((cols, rows)) => {
                self.elsewhere = elsewhere;
                (self.view).update(cx, |v, cx| v.follow_size(cols, rows, cx));
            }
            None => self.take_size(false, cx),
        }
    }

    fn offered(&mut self, text: &str, cx: &mut Context<Self>) {
        // Pasted into a shell, a last line's end would run it.
        let text = text.trim_end_matches(['\r', '\n']);
        if text.is_empty() {
            return;
        }
        // The same again (a program redrawing itself) isn't a change.
        let since = match &self.offer {
            Some(offer) if offer.text == text => offer.since,
            _ => Instant::now(),
        };
        let timeout = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(OFFER_SHOWN).await;
            let _ = this.update(cx, |this, cx| {
                this.offer = None;
                cx.notify();
            });
        });
        self.offer = Some(Offer {
            text: text.to_owned(),
            since,
            _timeout: timeout,
        });
        cx.notify();
    }

    fn copy_offer(&mut self, cx: &mut Context<Self>) {
        if self
            .offer
            .as_ref()
            .is_none_or(|offer| offer.since.elapsed() < OFFER_SETTLES)
        {
            return;
        }
        if let Some(offer) = self.offer.take() {
            cx.write_to_clipboard(ClipboardItem::new_string(offer.text));
        }
        cx.notify();
    }

    fn render_offer(&self, p: &Palette, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let offer = self.offer.as_ref()?;
        let (first, more) = offer_label(&offer.text);
        Some(
            h_flex()
                .id("terminal-offer")
                .absolute()
                .bottom_2()
                .right_4()
                .max_w(relative(0.9))
                .gap_1p5()
                .px_2()
                .py_1()
                .rounded(px(6.))
                .border_1()
                .border_color(p.border)
                .bg(p.elevated)
                .text_xs()
                .text_color(p.foreground)
                .cursor_pointer()
                .hover(|d| d.border_color(p.accent))
                .says("Copy")
                .child(Icon::new(IconName::Copy).xsmall())
                .child(div().flex_shrink_0().child("Copy"))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_family(p.mono.clone())
                        .text_color(p.muted_foreground)
                        .child(first),
                )
                .children(more.map(|more| div().flex_shrink_0().child(more)))
                .occlude()
                .claims_press()
                .on_click(cx.listener(|this, _, _, cx| this.copy_offer(cx))),
        )
    }

    /// Fire-and-forget request; the daemon answers keystrokes in order.
    fn send(&self, body: Request, cx: &mut Context<Self>) {
        if let Some(client) = self.store.read(cx).client() {
            let fut = client.request(body);
            cx.background_executor()
                .spawn(async move {
                    let _ = fut.await;
                })
                .detach();
        }
    }

    fn open(&mut self, cx: &mut Context<Self>) {
        self.opening = true;
        self.error = None;
        let (cols, rows) = if self.size.0 > 0 {
            self.size
        } else {
            (100, 30)
        };
        let body = Request::TerminalOpen {
            root: self.root.clone(),
            cols,
            rows,
            key: Some(self.key.clone()),
            command: self.run.take(),
            folder: self.folder.clone(),
        };
        request_in(&self.store, body, cx, |this, result, cx| {
            this.opening = false;
            match result {
                Ok(Response::Terminal { terminal }) => this.attach(terminal, cx),
                Ok(other) => this.error = Some(format!("unexpected response: {other:?}")),
                Err(err) => this.error = Some(err.message),
            }
            cx.notify();
        });
        cx.notify();
    }

    /// The daemon's shell for this pane: follow it.
    fn attach(&mut self, terminal: loft_protocol::TerminalInfo, cx: &mut Context<Self>) {
        self.id = Some(terminal.id.clone());
        self.exited = None;
        // The grid may have changed while the open was in flight.
        let there = (terminal.cols, terminal.rows);
        if terminal.is_elsewhere {
            self.follow(Some(there), cx);
        }
        if std::mem::take(&mut self.is_entered) {
            self.enter(cx);
        } else if !terminal.is_elsewhere && self.size != there {
            self.send_size(false, cx);
        }
        let weak = cx.entity().downgrade();
        self.store
            .update(cx, |s, cx| s.subscribe_terminal(terminal.id, weak, cx));
    }

    pub fn restart(&mut self, cx: &mut Context<Self>) {
        if self.opening {
            return;
        }
        self.exited = None;
        self.title = None;
        self.offer = None;
        self.view.update(cx, |v, cx| v.reset(cx));
        match self.id.take() {
            // Close first: an open racing ahead would reattach the old shell.
            Some(id) => {
                self.opening = true;
                self.store.update(cx, |s, _| s.forget_terminal(&id));
                request_in(
                    &self.store,
                    Request::TerminalClose { id },
                    cx,
                    |this, _, cx| this.open(cx),
                );
            }
            None => self.open(cx),
        }
    }

    /// Tab label: the action it runs, else the program's title, else the
    /// shell's name.
    pub fn label(&self) -> String {
        match (&self.action, &self.title) {
            (Some(action), _) => action.clone(),
            (None, Some(t)) if !t.is_empty() => t.clone(),
            _ => "Shell".into(),
        }
    }

    /// Run `command` here, typed as the user would: in the shell about to
    /// open, in a new one if the last has exited, and in a live one only
    /// if what it ran before has ended (the daemon can tell).
    pub fn run(&mut self, command: String, folder: Option<String>, cx: &mut Context<Self>) {
        self.folder = folder;
        if self.exited.is_some() {
            self.run = Some(command);
            self.restart(cx);
        } else if self.id.is_some() {
            // The same key: the daemon answers with the shell it has (no
            // size given, so that is left alone).
            let body = Request::TerminalOpen {
                root: self.root.clone(),
                cols: 0,
                rows: 0,
                key: Some(self.key.clone()),
                command: Some(command),
                folder: self.folder.clone(),
            };
            request_in(&self.store, body, cx, |this, result, cx| {
                // The shell had just ended, so this is a new one.
                if let Ok(Response::Terminal { terminal }) = result
                    && this.id.as_ref().is_some_and(|id| *id != terminal.id)
                {
                    if let Some(old) = this.id.take() {
                        this.store.update(cx, |s, _| s.forget_terminal(&old));
                    }
                    this.view.update(cx, |v, cx| v.reset(cx));
                    this.attach(terminal, cx);
                    cx.notify();
                }
            });
        } else if !self.opening {
            // Opens once the view knows its size.
            self.run = Some(command);
        }
    }

    /// Close the shell for good (its tab is going away).
    pub fn close(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.id.take() {
            self.store.update(cx, |s, _| s.forget_terminal(&id));
            self.send(Request::TerminalClose { id }, cx);
        }
    }

    // -- fed by the store ---------------------------------------------------

    pub fn on_replay(
        &mut self,
        bytes: &[u8],
        terminal: &loft_protocol::TerminalInfo,
        cx: &mut Context<Self>,
    ) {
        self.view.update(cx, |v, cx| v.replay(bytes, cx));
        self.exited = terminal.exited;
        self.on_sized(terminal.cols, terminal.rows, terminal.is_elsewhere, cx);
        cx.notify();
    }

    /// (While the store is updating, which a word to the daemon reads: that waits for the next tick.)
    pub fn on_sized(&mut self, cols: u16, rows: u16, is_elsewhere: bool, cx: &mut Context<Self>) {
        let pane = cx.weak_entity();
        let size = (cols, rows);
        cx.defer(move |cx| {
            _ = pane.update(cx, |pane, cx| {
                if !is_elsewhere && pane.elsewhere.is_some_and(|there| there != size) {
                    // Another window here took it, and has given it its size.
                    pane.elsewhere = None;
                    let own = pane.view.update(cx, |view, cx| view.take_size(cx));
                    pane.size = own.unwrap_or(pane.size);
                    return;
                }
                pane.follow(is_elsewhere.then_some(size), cx)
            })
        });
    }

    pub fn on_output(&mut self, bytes: &[u8], cx: &mut Context<Self>) {
        self.view.update(cx, |v, cx| v.feed(bytes, cx));
    }

    pub fn on_exit(&mut self, code: Option<i32>, cx: &mut Context<Self>) {
        self.exited = Some(code.unwrap_or(-1));
        cx.notify();
    }

    /// The daemon lost the terminal (e.g. it restarted): start a new one.
    /// Called while the store is updating, so the reopen (which reads the
    /// store) runs on the next tick.
    pub fn on_lost(&mut self, cx: &mut Context<Self>) {
        self.id = None;
        self.exited = None;
        self.offer = None;
        self.opening = true;
        self.view.update(cx, |v, cx| v.reset(cx));
        cx.spawn(async move |this, cx| {
            let _ = this.update(cx, |this, cx| {
                if this.store.read(cx).terminals_allowed() {
                    this.open(cx);
                } else {
                    // Not ours to open right now; `render` opens it once
                    // terminals are allowed again.
                    this.opening = false;
                    this.blocked = true;
                }
            });
        })
        .detach();
    }
}

impl Render for TerminalPane {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        // A browser session the daemon doesn't give a shell to.
        if !self.store.read(cx).terminals_allowed() {
            self.blocked = true;
            return crate::host_ui::unavailable(
                IconName::SquareTerminal,
                "Terminals are off for browsers",
                "Turn them on in the desktop app: Settings ▸ More ▸ Web Access.",
                &p,
            );
        }
        if std::mem::take(&mut self.blocked) && self.id.is_none() && !self.opening {
            // Allowed again, and the shell it had is gone: open one.
            self.error = None;
            cx.spawn(async move |this, cx| {
                let _ = this.update(cx, |this, cx| {
                    if this.id.is_none() && !this.opening {
                        this.open(cx);
                    }
                });
            })
            .detach();
        }
        let (mono, size) = (p.mono.clone(), p.mono_size);
        self.view.update(cx, |v, cx| v.set_font(mono, size, cx));
        let label = self.title.clone().unwrap_or_else(|| "Terminal".into());
        let header = h_flex()
            .h(px(32.))
            .flex_shrink_0()
            .px_3()
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(p.border)
            .text_xs()
            .text_color(p.muted_foreground)
            .child(Icon::new(IconName::SquareTerminal).xsmall())
            .child(div().flex_1().min_w_0().truncate().child(label))
            .when_some(self.exited, |d, code| {
                d.child(
                    div()
                        .text_color(if code == 0 {
                            p.muted_foreground
                        } else {
                            p.warning
                        })
                        .child(format!("exited ({code}) · Enter to restart")),
                )
            })
            .child(
                h_flex()
                    .id("terminal-restart")
                    .gap_1()
                    .px_2()
                    .py(px(2.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(|d| d.bg(p.hover).text_color(p.foreground))
                    .says("Restart")
                    .child(Icon::new(IconName::RotateCw).xsmall())
                    .child("Restart")
                    .on_click(cx.listener(|this, _, _, cx| this.restart(cx))),
            );
        v_flex()
            .size_full()
            .child(header)
            .when_some(self.error.clone(), |d, err| {
                d.child(
                    div()
                        .px_3()
                        .py_1()
                        .text_xs()
                        .bg(p.danger_soft)
                        .text_color(p.danger)
                        .child(err),
                )
            })
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    // (It may have had the keys all along.)
                    .capture_any_mouse_down(cx.listener(|this, _, _, cx| this.enter(cx)))
                    .child(self.view.clone())
                    .children(self.render_offer(&p, cx)),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_offer_says_what_would_be_copied() {
        let label = |text: &str| {
            let (first, more) = offer_label(text);
            (first, more.unwrap_or_default())
        };
        let is = |first: &str, more: &str| (first.to_owned(), more.to_owned());
        assert_eq!(label("AB12-CD34"), is("AB12-CD34", ""));
        assert_eq!(label("one\ntwo"), is("one", "1 more line"));
        assert_eq!(label("one\r\ntwo\r\nthree"), is("one", "2 more lines"));
        assert_eq!(label("a\u{202e}b"), is("a\\u{202e}b", ""));
    }
}
