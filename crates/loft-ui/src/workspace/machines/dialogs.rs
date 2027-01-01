// Changed for Aere Agents: new here.
//! The menus of a machine and of what is on it, and the questions before something there is renamed or removed.

use super::super::*;
use super::said::{self, Help};
use super::*;
use crate::buttons::{self};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::dialog::{DialogAction, DialogClose, DialogFooter};
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::{ClickEvent, WeakEntity};
use loft_protocol::{MachineState, MachineTrouble};

type MenuCx<'a> = Context<'a, PopupMenu>;

/// Does what helps.
pub(super) fn help(
    store: &Entity<AppStore>,
    machine: &str,
    help: Help,
    window: &mut Window,
    cx: &mut App,
) {
    match help {
        // (Asked again, the other machine shows a number again.)
        Help::TryAgain | Help::AskAgain => {
            store.update(cx, |s, cx| s.do_there(machine, MachineAct::TryAgain, cx));
        }
        Help::Connect => settings(store, cx),
        Help::GetTailscale => {
            crate::file_links::open_outside("https://tailscale.com/download", cx);
        }
        Help::OpenTailscale => open_tailscale(store, cx),
        Help::SignIn => {
            let link = store
                .read(cx)
                .other_machines
                .get(machine)
                .and_then(|one| one.sign_in_url.clone());
            match link.filter(|url| url.starts_with("https://login.tailscale.com/")) {
                Some(url) => crate::file_links::open_outside(&url, cx),
                None => store.update(cx, |s, cx| s.do_there(machine, MachineAct::TryAgain, cx)),
            }
        }
        Help::SetUp => {
            let Some(found) = store.read(cx).other_machines.get(machine).cloned() else {
                return;
            };
            let name = found.name.clone();
            let text = match said::is_mac(&found.kind) {
                true => format!(
                    "Open Aere on {name} and turn on Settings, Your Machines there. Then try again."
                ),
                false => {
                    format!("Put Aere on {name} in your account there and open it. Then try again.")
                }
            };
            let (store, id) = (store.clone(), machine.to_owned());
            ask(
                format!("Put Aere on {name}"),
                text,
                "Try Again",
                window,
                cx,
                move |cx| {
                    store.update(cx, |s, cx| s.do_there(&id, MachineAct::TryAgain, cx));
                },
            );
        }
    }
}

fn open_tailscale(store: &Entity<AppStore>, cx: &mut App) {
    #[cfg(target_os = "macos")]
    {
        let opened = std::process::Command::new("/usr/bin/open")
            .args(["-a", "Tailscale"])
            .spawn();
        match opened {
            // (Whoever starts a program waits for it, or it stays in the list of processes.)
            Ok(mut open) => _ = std::thread::spawn(move || open.wait()),
            Err(why) => tracing::warn!("Tailscale couldn't be opened: {why}"),
        }
    }
    _ = (store, cx);
}

fn settings(store: &Entity<AppStore>, cx: &mut App) {
    crate::settings::open(store.clone(), Some(crate::settings::Section::Machines), cx);
}

/// What the + of a machine's heading offers. `machine` may be this computer.
pub(super) fn new_menu(
    store: &Entity<AppStore>,
    machine: &str,
    view: WeakEntity<WorkspaceView>,
) -> impl Fn(PopupMenu, &mut Window, &mut MenuCx) -> PopupMenu + 'static {
    let (store, machine) = (store.clone(), machine.to_owned());
    move |menu, _, cx| {
        let found = store.read(cx).other_machines.get(&machine);
        let (has_chats, is_on) = match found {
            Some(there) => (!there.needs_folder, there.is_on()),
            None => (true, machine == HERE),
        };
        let chat = {
            let (store, machine, view) = (store.clone(), machine.clone(), view.clone());
            PopupMenuItem::new("New Chat")
                .disabled(!is_on)
                .on_click(move |_, _, cx| {
                    new_chat(&store, &machine, cx);
                    _ = view.update(cx, |view, cx| view.uncover(cx));
                })
        };
        let project = {
            let (store, machine) = (store.clone(), machine.clone());
            PopupMenuItem::new("New Project\u{2026}")
                .disabled(!is_on)
                .on_click(move |_, window, cx| {
                    let (store, machine) = (store.clone(), machine.clone());
                    // (Once the menu is gone, so that the field has the keys.)
                    window.defer(cx, move |window, cx| {
                        let there = Some(machine).filter(|machine| machine != HERE);
                        crate::project::sheet::new_project_on(&store, there, window, cx);
                    });
                })
        };
        menu.when(has_chats, |menu| menu.item(chat)).item(project)
    }
}

/// An empty chat there, unless nothing can be started there now: then that is said.
pub(in crate::workspace) fn new_chat(store: &Entity<AppStore>, machine: &str, cx: &mut App) {
    store.update(cx, |s, cx| {
        let Some(there) = s.other_machines.get(machine) else {
            if machine == HERE {
                s.new_chat(None, cx);
            }
            return;
        };
        let (_, problem) = said::as_a_place(there, now_ms());
        let Some(problem) = problem else {
            return s.new_chat_there(machine, cx);
        };
        s.look_for_agents(machine, cx);
        s.fail(problem, cx);
    });
}

/// A right-click on another machine's heading.
pub(super) fn machine_menu(
    store: &Entity<AppStore>,
    machine: &Machine,
    view: WeakEntity<WorkspaceView>,
) -> impl Fn(PopupMenu, &mut Window, &mut MenuCx) -> PopupMenu + 'static {
    let (store, id) = (store.clone(), machine.id.clone());
    move |menu, window, cx| {
        let Some(machine) = store.read(cx).other_machines.get(&id).cloned() else {
            return menu;
        };
        let to = |help: Help| {
            let (store, id) = (store.clone(), id.clone());
            move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                self::help(&store, &id, help, window, cx)
            }
        };
        let helps = said::help(&machine, now_ms()).filter(|help| *help != Help::TryAgain);
        let menu = menu
            .when_some(helps, |menu, help| {
                menu.item(PopupMenuItem::new(help.title()).on_click(to(help)))
            })
            .item(
                PopupMenuItem::new("Try Again")
                    .disabled(machine.is_on())
                    .on_click(to(Help::TryAgain)),
            )
            .separator();
        let menu = new_menu(&store, &id, view.clone())(menu, window, cx);
        let terminal = {
            let (view, id) = (view.clone(), id.clone());
            PopupMenuItem::new("Terminal")
                .disabled(!terminals::is_offered(&machine))
                .on_click(move |_, window, cx| {
                    _ = view.update(cx, |view, cx| view.open_terminals_there(&id, window, cx));
                })
        };
        let menu = menu.item(terminal);
        let rename = renames(&store, &machine);
        let page = store.clone();
        let (store, name) = (store.clone(), machine.name.clone());
        menu.item(
            PopupMenuItem::new("Your Machines Settings\u{2026}")
                .on_click(move |_, _, cx| settings(&page, cx)),
        )
        .item(PopupMenuItem::new("Rename\u{2026}").on_click(rename))
        .separator()
        .item(
            PopupMenuItem::new(format!("Remove {name}\u{2026}"))
                .on_click(move |_, window, cx| remove_machine(store.clone(), &machine, window, cx)),
        )
    }
}

fn renames(
    store: &Entity<AppStore>,
    machine: &Machine,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let (store, machine) = (store.clone(), machine.clone());
    move |_, window, cx| {
        let (store, machine) = (store.clone(), machine.clone());
        window.defer(cx, move |window, cx| {
            rename_machine(store, machine, window, cx);
        });
    }
}

/// What can be done with one on the page that is about them.
pub(crate) fn options(
    store: &Entity<AppStore>,
    machine: &str,
) -> impl Fn(PopupMenu, &mut Window, &mut MenuCx) -> PopupMenu + 'static {
    let (store, id) = (store.clone(), machine.to_owned());
    move |menu, _, cx| {
        let Some(machine) = store.read(cx).other_machines.get(&id).cloned() else {
            return menu;
        };
        let again = {
            let (store, id) = (store.clone(), id.clone());
            move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                help(&store, &id, Help::TryAgain, window, cx)
            }
        };
        let menu = menu.when(!machine.is_on(), |menu| {
            menu.item(PopupMenuItem::new("Try Again").on_click(again))
        });
        let rename = renames(&store, &machine);
        let store = store.clone();
        menu.item(PopupMenuItem::new("Rename\u{2026}").on_click(rename))
            .separator()
            .item(
                PopupMenuItem::new("Remove\u{2026}").on_click(move |_, window, cx| {
                    remove_machine(store.clone(), &machine, window, cx)
                }),
            )
    }
}

/// One that may only come in, such as a phone.
pub(crate) fn ask_to_remove(
    store: &Entity<AppStore>,
    device: &loft_protocol::DoorDevice,
    window: &mut Window,
    cx: &mut App,
) {
    let title = format!("Remove {}?", device.name);
    let text = format!(
        "It can\u{2019}t open this {}\u{2019}s projects any more, until you allow it again.",
        said::THIS
    );
    let (store, id) = (store.clone(), device.id.clone());
    ask(title, text, "Remove", window, cx, move |cx| {
        let remove = Request::DoorRemove { id: id.clone() };
        store.update(cx, |s, cx| s.request(remove, cx, |_, _, _| {}));
    });
}

/// A right-click on a project of another machine's.
pub(super) fn project_menu(
    store: &Entity<AppStore>,
    machine: &Machine,
    project: &MachineProject,
) -> impl Fn(PopupMenu, &mut Window, &mut MenuCx) -> PopupMenu + 'static {
    let (store, key, id) = (store.clone(), machine.id.clone(), project.id.clone());
    move |menu, _, cx| {
        let there = store.read(cx).other_machines.get(&key);
        let Some((machine, project)) = there.and_then(|m| Some((m, super::project(m, &id)?)))
        else {
            return menu;
        };
        let open = {
            let place = Place {
                machine: key.clone(),
                what: What::Project {
                    id: id.clone(),
                    thread: None,
                },
            };
            let store = store.clone();
            PopupMenuItem::new("Open Project")
                .on_click(move |_, _, cx| store.update(cx, |s, cx| s.open_place(place.clone(), cx)))
        };
        let menu = menu.item(open);
        // (An older Aere there wouldn't know what is asked of it.)
        if machine.agents.is_none() {
            return menu;
        }
        let rename = {
            let (store, machine, project) = (store.clone(), machine.clone(), project.clone());
            move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                let (store, machine, project) = (store.clone(), machine.clone(), project.clone());
                window.defer(cx, move |window, cx| {
                    rename_project(store, &machine, project, window, cx);
                });
            }
        };
        let (store, name) = (store.clone(), machine.name.clone());
        let (is_on, key, project) = (machine.is_on(), key.clone(), project.clone());
        menu.item(
            PopupMenuItem::new("Rename\u{2026}")
                .disabled(!is_on)
                .on_click(rename),
        )
        .separator()
        .item(
            PopupMenuItem::new("Remove Project\u{2026}")
                .disabled(!is_on)
                .on_click(move |_, window, cx| {
                    remove_project(store.clone(), key.clone(), &name, &project, window, cx)
                }),
        )
    }
}

fn buttons(ok: &'static str, is_danger: bool) -> DialogFooter {
    let look = match is_danger {
        true => buttons::sure,
        false => buttons::main,
    };
    let button = look("ok").label(ok);
    #[cfg(all(test, feature = "test-support"))]
    let button = button.debug_selector(|| "ok".into());
    DialogFooter::new()
        .child(DialogClose::new().child(buttons::soft("cancel").label("Cancel")))
        .child(DialogAction::new().child(button))
}

/// Asks for a name. `note` stands under the field.
pub(super) fn ask_name(
    title: String,
    note: String,
    name: String,
    ok: &'static str,
    window: &mut Window,
    cx: &mut App,
    then: impl Fn(String, &mut App) + 'static,
) {
    let end = name.len();
    let field = cx.new(|cx| InputState::new(window, cx).default_value(name));
    field.update(cx, |field, cx| {
        field.focus(window, cx);
        field.set_selected_range(0..end, cx);
    });
    let then = std::rc::Rc::new(then);
    window.open_dialog(cx, move |dialog, _, cx| {
        let p = Palette::of(cx);
        let (read, then) = (field.clone(), then.clone());
        dialog
            .centered()
            .title(crate::reader::title(title.clone()))
            .child(
                v_flex().gap(px(8.)).child(Input::new(&field)).child(
                    div()
                        .text_sm()
                        .text_color(p.muted_foreground)
                        .child(crate::reader::text(note.clone())),
                ),
            )
            .footer(buttons(ok, false))
            .on_ok(move |_, _, cx| {
                let name = read.read(cx).value().trim().to_owned();
                then(name, cx);
                true
            })
    });
}

fn rename_machine(store: Entity<AppStore>, machine: Machine, window: &mut Window, cx: &mut App) {
    let title = format!("Rename {}", machine.name);
    let there = match said::is_mac(&machine.kind) {
        true => "The other Mac",
        false => "That machine",
    };
    let note = format!("Only here. {there} keeps its own name.");
    let id = machine.id;
    ask_name(
        title,
        note,
        machine.name,
        "Rename",
        window,
        cx,
        move |name, cx| {
            let act = MachineAct::Rename { name };
            store.update(cx, |s, cx| s.do_there(&id, act, cx));
        },
    );
}

pub(super) fn rename_project(
    store: Entity<AppStore>,
    machine: &Machine,
    project: MachineProject,
    window: &mut Window,
    cx: &mut App,
) {
    let title = format!("Rename {}", project.name);
    let note = format!(
        "It is called that on {} and on every device that opens it.",
        machine.name
    );
    let (key, id, before) = (machine.id.clone(), project.id, project.name.clone());
    ask_name(
        title,
        note,
        project.name,
        "Rename",
        window,
        cx,
        move |name, cx| {
            if name.is_empty() || name == before {
                return;
            }
            let act = MachineAct::RenameProject {
                project: id.clone(),
                name,
            };
            store.update(cx, |s, cx| s.do_there(&key, act, cx));
        },
    );
}

pub(super) fn ask(
    title: String,
    text: String,
    ok: &'static str,
    window: &mut Window,
    cx: &mut App,
    then: impl Fn(&mut App) + 'static,
) {
    let then = std::rc::Rc::new(then);
    window.open_dialog(cx, move |dialog, _, _| {
        let then = then.clone();
        dialog
            .centered()
            .title(crate::reader::title(title.clone()))
            .child(crate::reader::text(text.clone()))
            .footer(buttons(ok, true))
            .on_ok(move |_, _, cx| {
                then(cx);
                true
            })
    });
}

fn remove_words(machine: &Machine) -> String {
    let stay = "The projects themselves stay where they are.";
    let both = said::both(&machine.kind);
    if machine.is_one_way {
        let (name, leave) = (&machine.name, "Its projects leave this sidebar.");
        let may = machine.terminals.as_ref().map(|t| t.is_allowed);
        return match (&machine.state, may) {
            (MachineState::On, Some(true)) => {
                format!("{leave} The terminals you opened there end.")
            }
            (MachineState::On, _) => format!("{leave} On {name} nothing changes."),
            _ => format!(
                "{leave} It isn\u{2019}t reachable now, so if this {} may use its terminal, turn that off there too.",
                said::THIS
            ),
        };
    }
    match machine.state {
        MachineState::On => {
            format!("Neither {both} opens the other\u{2019}s projects any more. {stay}")
        }
        MachineState::Trouble {
            why: MachineTrouble::Removed | MachineTrouble::NotLooking,
        } => stay.into(),
        _ => format!(
            "It isn\u{2019}t reachable now, so it still has this {} in its list. Remove it there too.",
            said::THIS
        ),
    }
}

fn remove_machine(store: Entity<AppStore>, machine: &Machine, window: &mut Window, cx: &mut App) {
    let title = format!("Remove {}?", machine.name);
    let id = machine.id.clone();
    ask(
        title,
        remove_words(machine),
        "Remove",
        window,
        cx,
        move |cx| {
            let remove = Request::DoorRemove { id: id.clone() };
            store.update(cx, |s, cx| s.request(remove, cx, |_, _, _| {}));
        },
    );
}

pub(super) fn remove_project(
    store: Entity<AppStore>,
    key: String,
    machine: &str,
    project: &MachineProject,
    window: &mut Window,
    cx: &mut App,
) {
    let title = format!("Remove {}?", project.name);
    let folder = match project.folder_line.starts_with("No folder") {
        true => "",
        false => " The folder, its branches and copies with unsaved work stay.",
    };
    let text = format!("Its chats go from {machine}.{folder}");
    let id = project.id.clone();
    ask(title, text, "Remove", window, cx, move |cx| {
        let act = MachineAct::RemoveProject {
            project: id.clone(),
        };
        store.update(cx, |s, cx| s.do_there(&key, act, cx));
    });
}

#[cfg(test)]
mod tests {
    use super::super::said::tests::machine;
    use super::*;

    #[test]
    fn what_removing_a_machine_leaves_behind_is_said() {
        let on = remove_words(&machine("Mac mini", MachineState::On));
        assert!(on.starts_with("Neither "));
        let why = MachineTrouble::Asleep;
        let asleep = remove_words(&machine("Mac mini", MachineState::Trouble { why }));
        assert!(asleep.ends_with("Remove it there too."));
        // It took this computer off its list already: nothing is left to do there.
        let why = MachineTrouble::Removed;
        let gone = remove_words(&machine("Mac mini", MachineState::Trouble { why }));
        assert_eq!(gone, "The projects themselves stay where they are.");
        // Over SSH it never had this one in its own list.
        let mut one_way = machine("Mac mini", MachineState::On);
        one_way.is_one_way = true;
        assert!(remove_words(&one_way).ends_with("On Mac mini nothing changes."));
        one_way.terminals = Some(loft_protocol::MachineTerminals {
            is_allowed: true,
            ..Default::default()
        });
        assert!(remove_words(&one_way).ends_with("The terminals you opened there end."));
        one_way.state = MachineState::Trouble { why };
        assert!(remove_words(&one_way).ends_with("turn that off there too."));
    }
}
