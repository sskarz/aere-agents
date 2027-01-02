// Changed for Aere Agents.
//! Settings → Your machines, over SSH: a window on another computer.
//! Connect to one (typed, connected to before, or from `~/.ssh/config`),
//! forget one, and see whether other computers can connect to this one.
//! Out of the way until somebody asks for it.
//!
//! Desktop only: a window on another computer is the desktop app's.

use super::{SettingsView, look};
use crate::buttons::{self, Fits as _};
use crate::theme::Palette;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, AppContext as _, Context, Entity, IntoElement, ParentElement as _, SharedString,
    Styled as _, Subscription, Window, div, prelude::FluentBuilder as _, px,
};

#[derive(Default)]
pub(super) struct SshPage {
    /// Somebody asked for it.
    is_open: bool,
    /// The host field, and its subscription.
    input: Option<(Entity<InputState>, Subscription)>,
    /// What's wrong with what was typed.
    error: Option<String>,
    /// Whether something answers on this computer's SSH port (Remote Login
    /// on a Mac, OpenSSH Server on Windows); `None` until looked.
    remote_login: Option<bool>,
    /// What others type to reach this computer (`me@studio.local`).
    reach_me: Option<String>,
    asked: bool,
}

/// Whether SSH answers here, and what others would type to reach this
/// computer. Off the main thread: it waits on a port and may run `scutil`.
fn look_at_this_computer() -> (bool, Option<String>) {
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], 22));
    let listening =
        std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(400)).is_ok();
    let var = |name| std::env::var(name).ok().filter(|v| !v.is_empty());
    let (user, name) = if cfg!(windows) {
        // Windows answers to its name on the local network (mDNS) too.
        (
            var("USERNAME"),
            var("COMPUTERNAME").map(|n| n.to_lowercase()),
        )
    } else {
        let name = std::process::Command::new("scutil")
            .args(["--get", "LocalHostName"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
            .filter(|n| !n.is_empty());
        (var("USER"), name)
    };
    let name = name.map(|n| format!("{n}.local"));
    let reach = match (user, name) {
        (Some(user), Some(name)) => Some(format!("{user}@{name}")),
        (None, Some(name)) => Some(name),
        _ => None,
    };
    (listening, reach)
}

/// Installs (if need be) and starts Windows' own SSH server, now and at every
/// start. For PowerShell run as administrator.
const WINDOWS_SSH_SETUP: &str = "Add-WindowsCapability -Online -Name OpenSSH.Server~~~~0.0.1.0; \
Set-Service sshd -StartupType Automatic; Start-Service sshd";

/// This system's SSH server: its name, and how to turn it on.
fn ssh_server() -> (&'static str, &'static str) {
    if cfg!(target_os = "macos") {
        ("Remote Login", "Off")
    } else if cfg!(windows) {
        (
            "OpenSSH Server",
            "Off: run the setup command in PowerShell as administrator.",
        )
    } else {
        ("SSH server", "Off: install and start OpenSSH (sshd).")
    }
}

impl SettingsView {
    fn connect_to(&mut self, host: String, cx: &mut Context<Self>) {
        let host = host.trim().to_owned();
        if !loft_client::valid_destination(&host) {
            self.ssh.error = Some(if host.is_empty() {
                "Type a host first.".into()
            } else {
                format!("“{host}” isn't an SSH host: use an alias, host or user@host.")
            });
            cx.notify();
            return;
        }
        self.ssh.error = None;
        cx.notify();
        cx.defer(move |cx| {
            crate::windows::open_remote(host, cx);
        });
    }

    /// The person's machines, and under them what goes over SSH.
    pub(super) fn machines_page(
        &mut self,
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.machines.is_none() {
            let store = self.store.clone();
            let page = cx.new(|cx| super::machines::MachinesView::new(&store, cx));
            self.machines = Some(page);
        }
        // A window that is another computer's: Aere Agents' own way, beside the machines above.
        let ssh = if !crate::theme::extras(cx) {
            None
        } else if self.ssh.is_open {
            // (It may be long: many computers.)
            Some(self.ssh_page(p, window, cx))
        } else {
            let open = buttons::bare("ssh-open")
                .on_row()
                .label("A Window on Another Computer…")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.ssh.is_open = true;
                    cx.notify();
                }));
            Some(h_flex().ml(px(-8.)).child(open).into_any_element())
        };
        v_flex()
            .gap(px(look::GAP))
            .children(self.machines.clone())
            .children(ssh)
            .into_any_element()
    }

    fn ssh_page(&mut self, p: &Palette, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if !self.ssh.asked {
            self.ssh.asked = true;
            cx.spawn(async move |this, cx| {
                let (listening, reach) = cx
                    .background_executor()
                    .spawn(async { look_at_this_computer() })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    this.ssh.remote_login = Some(listening);
                    this.ssh.reach_me = reach;
                    cx.notify();
                });
            })
            .detach();
        }
        if self.ssh.input.is_none() {
            let input =
                cx.new(|cx| InputState::new(window, cx).placeholder("user@host or an alias"));
            let sub = cx.subscribe_in(&input, window, |this, state, event, _, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let host = state.read(cx).value().to_string();
                    this.connect_to(host, cx);
                }
            });
            self.ssh.input = Some((input, sub));
        }
        let input = self
            .ssh
            .input
            .as_ref()
            .map(|(i, _)| i.clone())
            .expect("made above");

        let mut page = self.boxes(p).part("Open a window over SSH");
        let typed = input.clone();
        page = page.child(
            h_flex()
                .py(px(10.))
                .gap_2()
                .child(div().flex_1().child(Input::new(&input).small()))
                .child(
                    buttons::main("computers-connect")
                        .on_row()
                        .label("Connect")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let host = typed.read(cx).value().to_string();
                            this.connect_to(host, cx);
                        })),
                ),
        );
        if let Some(error) = &self.ssh.error {
            page = page.child(
                div()
                    .py(px(8.))
                    .text_size(px(12.))
                    .text_color(p.danger)
                    .child(error.clone()),
            );
        }

        // Connected to before, then the rest of ~/.ssh/config.
        let recent = crate::remote::recent(cx);
        let configured: Vec<String> = crate::remote::ssh_config_hosts()
            .into_iter()
            .filter(|h| !recent.contains(h))
            .collect();
        if !recent.is_empty() {
            page = page.part("Connected before");
            for host in &recent {
                page = page.child(self.computer_row(host, true, p, cx));
            }
        }
        if !configured.is_empty() {
            page = page.part("From ~/.ssh/config");
            for host in &configured {
                page = page.child(self.computer_row(host, false, p, cx));
            }
        }

        // This computer, for the other side.
        let (server, how) = ssh_server();
        let login = match self.ssh.remote_login {
            None => "Looking…",
            Some(true) => "On",
            Some(false) => how,
        };
        let set_up = if cfg!(target_os = "macos") {
            buttons::flat("computers-sharing", cx)
                .label("Open Sharing settings")
                .on_click(|_, _, cx| {
                    cx.open_url("x-apple.systempreferences:com.apple.Sharing-Settings.extension")
                })
                .into_any_element()
        } else if cfg!(windows) && self.ssh.remote_login == Some(false) {
            let button = buttons::flat("computers-ssh-setup", cx);
            let text = || WINDOWS_SSH_SETUP.into();
            buttons::copies(button, "computers-ssh-setup", "Copy setup command", text)
                .into_any_element()
        } else {
            div().into_any_element()
        };
        page = page
            .part("This computer")
            .child(self.setting_row(server, login, set_up, p));
        if let Some(reach) = self.ssh.reach_me.clone() {
            let copy = reach.clone();
            let button = buttons::flat("computers-copy-address", cx);
            page = page.child(
                self.setting_row(
                    "Address",
                    &reach,
                    buttons::copies(button, "computers-copy-address", "Copy", move || {
                        copy.clone()
                    })
                    .into_any_element(),
                    p,
                ),
            );
        }
        page.into_any_element()
    }

    fn computer_row(
        &self,
        host: &str,
        recent: bool,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = crate::windows::is_open_on(host, cx);
        let (connect, forget) = (host.to_owned(), host.to_owned());
        h_flex()
            .py(px(8.))
            .gap_3()
            .items_center()
            .child(
                gpui_kit::component::Icon::new(gpui_kit::assets::IconName::Server)
                    .small()
                    .text_color(if open { p.success } else { p.muted_foreground }),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_size(px(13.)).truncate().child(host.to_owned()))
                    .when(open, |d| {
                        d.child(
                            div()
                                .text_size(px(12.))
                                .text_color(p.muted_foreground)
                                .child("A window is open on it"),
                        )
                    }),
            )
            .when(recent, |d| {
                d.child(
                    buttons::flat(SharedString::from(format!("computers-forget-{host}")), cx)
                        .label("Forget")
                        .on_click(cx.listener(move |_, _, _, cx| {
                            crate::remote::forget(&forget, cx);
                            cx.notify();
                        })),
                )
            })
            .child(
                buttons::flat(SharedString::from(format!("computers-open-{host}")), cx)
                    .label(if open { "Show" } else { "Connect" })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.connect_to(connect.clone(), cx);
                    })),
            )
            .w_full()
            .min_h(px(44.))
            .into_any_element()
    }
}
