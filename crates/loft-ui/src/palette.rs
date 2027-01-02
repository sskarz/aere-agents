// Changed for Aere Agents.
//! Command palette (⌘K): jump to any thread across projects, or run an
//! action — app-wide or on the current thread — with its shortcut shown.
//!
//! Opened, it offers a few things: a new chat, a new project, Settings and the chats used last. What is typed finds all the rest.
//! Aere Agents' own tools are among it only with `ui.extras`.

mod extras;
mod projects;

use crate::chat_zoom::Step;
use crate::panel::Tab;
use crate::workspace::{
    AddProject, ChatActualSize, ChatZoomIn, ChatZoomOut, ConnectToComputer, GoToSidebar, Interrupt,
    NewChat, NewProject, NewTab, NewThread, NewWindow, OpenBoard, OpenBtw, OpenContextInspector,
    OpenInbox, OpenIssues, OpenPromptLibrary, OpenSettings, ShowBrowser, ShowChanges, ShowDevice,
    ShowFiles, ShowTerminal, TogglePanel, ToggleSidebar, ToggleTerminal, ToggleTheme,
    WorkspaceView, harness_name,
};
use crate::workspace::{Dictate, QuoteSelection};
use gpui_kit::SharedString;
use gpui_kit::assets::IconName;
use gpui_kit::component::command::{Command, CommandGroup, CommandItem, CommandState};
use gpui_kit::component::{IndexPath, WindowExt as _};
use gpui_kit::{
    Action, App, AppContext as _, Context, Entity, ParentElement as _, Styled as _, Window, px,
};
use loft_protocol::{HarnessId, ThreadStatus, ThreadWorkspace};
use std::rc::Rc;

type Run = Rc<dyn Fn(&mut WorkspaceView, &mut Window, &mut Context<WorkspaceView>)>;

#[derive(Clone)]
struct Entry {
    name: SharedString,
    item: CommandItem,
    run: Run,
}

fn entry(
    label: impl Into<String>,
    icon: IconName,
    action: Option<Box<dyn Action>>,
    run: impl Fn(&mut WorkspaceView, &mut Window, &mut Context<WorkspaceView>) + 'static,
) -> Entry {
    let name = SharedString::from(label.into());
    let mut item = CommandItem::new().label(name.clone()).icon(icon);
    // The action is only for the shortcut hint; `run` does the work.
    if let Some(action) = action {
        item = item.action(action);
    }
    Entry {
        name,
        item,
        run: Rc::new(run),
    }
}

/// So many of the chats used last show before anything is typed.
const CHATS_FIRST: usize = 6;

/// A new chat, a new project and Settings.
const AERE_FIRST: usize = 3;

/// What the command bar has, under a heading each, in their order.
type Groups = Vec<(String, Rc<Vec<Entry>>)>;

const AERE: &str = "Aere";
const CHATS: &str = "Chats";

/// Message search results for the palette's current query.
#[derive(Default)]
struct Found {
    seq: u64,
    query: String,
    hits: Vec<(loft_protocol::SearchHit, String)>,
}

/// Called from the workspace's own handlers (while it's being updated), so
/// it reads the store, not the view.
pub fn open(
    view: Entity<WorkspaceView>,
    store: &Entity<crate::store::AppStore>,
    window: &mut Window,
    cx: &mut App,
) {
    open_with(view, store, "", window, cx)
}

/// [`open`], with `query` already typed.
pub fn open_with(
    view: Entity<WorkspaceView>,
    store: &Entity<crate::store::AppStore>,
    query: &str,
    window: &mut Window,
    cx: &mut App,
) {
    // What is selected in the conversation now (opening the palette moves
    // the focus): it can be quoted from here.
    let selected = gpui_kit::base::TextSelection::selected_text(window, cx);
    let groups = build(store, selected.trim(), cx);
    let state = cx.new(|cx| CommandState::new(window, cx));
    if !query.is_empty() {
        state.update(cx, |s, cx| s.set_query(query, window, cx));
    }
    let found = cx.new(|_| Found::default());
    let focus = state.clone();
    let store = store.clone();
    let is_closing = Rc::new(std::cell::Cell::new(false));
    window.open_dialog(cx, move |dialog, window, cx| {
        let (is_closing, closes) = (is_closing.clone(), is_closing.clone());
        let view = view.clone();
        // What's typed also searches every thread's messages: those hits
        // go after the threads whose titles match.
        let typed = state.read(cx).query(cx);
        let mut all = shown(&groups, &store, &typed, cx);
        let messages = message_entries(&found, cx);
        if !messages.is_empty() {
            let at = all.iter().position(|(l, _)| l == CHATS);
            let at = at.map_or(all.len(), |i| i + 1);
            all.insert(at, ("Messages".to_owned(), Rc::new(messages)));
        }
        let all = Rc::new(all);
        let mut command = Command::new(&state)
            .bg(gpui_kit::transparent_black())
            .placeholder("Search chats, projects and settings…")
            .bordered(false)
            .max_h(px(460.));
        for (label, entries) in all.iter() {
            command = command.group(
                CommandGroup::new()
                    .label(label.clone())
                    .items(entries.iter().map(|e| e.item.clone())),
            );
        }
        let (found_q, store_q) = (found.clone(), store.clone());
        // Esc clears what's typed, then closes (the field would otherwise
        // keep the key to itself).
        let esc_state = state.clone();
        use gpui_kit::InteractiveElement as _;
        let esc =
            gpui_kit::div().capture_key_down(move |event: &gpui_kit::KeyDownEvent, window, cx| {
                if event.keystroke.key != "escape" {
                    return;
                }
                cx.stop_propagation();
                if esc_state.read(cx).query(cx).is_empty() {
                    window.close_dialog(cx);
                } else {
                    esc_state.update(cx, |s, cx| s.set_query("", window, cx));
                }
            });
        // The keyboard stays in the field: where the arrow keys are is told.
        let marked = crate::reader::is_on(window).then(|| {
            let at = state.read(cx).selected_index();
            let entry = at.and_then(|at| all.get(at.section)?.1.get(at.row));
            let name = entry.map_or_else(SharedString::default, |entry| entry.name.clone());
            crate::reader::tells("mark", name, false)
        });
        let narrow = crate::theme::is_narrow(window);
        let list = command
            .on_query(move |query, window, cx| {
                // (What shows goes by it, messages found or not.)
                window.refresh();
                search_messages(&found_q, &store_q, query, window, cx)
            })
            .on_confirm(move |ix: IndexPath, window, cx| {
                let entries = all.get(ix.section).map(|(_, entries)| entries);
                let Some(run) = entries.and_then(|it| it.get(ix.row)).map(|e| e.run.clone()) else {
                    return;
                };
                closes.set(true);
                window.close_dialog(cx);
                view.update(cx, |v, cx| run(v, window, cx));
            });
        dialog
            .children(marked)
            .w(crate::theme::dialog_width(window, 640.))
            .p_0()
            // The card in it brings its own paper and frame.
            .bg(gpui_kit::transparent_black())
            .border_0()
            .margin_top(px(if narrow { 24. } else { 96. }))
            .close_button(false)
            // The window behind stays as light as it is, so a press beside the card is heard here.
            .overlay(false)
            .child(
                esc.child(card(list, cx))
                    .on_mouse_down_out(move |_, window, cx| {
                        // (While it fades another may be there, which this would close.)
                        if !is_closing.replace(true) {
                            window.close_dialog(cx);
                        }
                    }),
            )
    });
    focus.update(cx, |s, cx| s.focus(window, cx));
}

/// The rows for what is typed. (The list leaves out those that don't have the words.)
fn shown(groups: &Groups, store: &Entity<crate::store::AppStore>, typed: &str, cx: &App) -> Groups {
    let mut all = groups.clone();
    if typed.trim().is_empty() {
        return at_first(all, crate::theme::extras(cx));
    }
    // (The list keeps this order: "new" is New chat before the project Newsletter.)
    comes_first(&mut all, AERE);
    let projects = projects::rows(store, typed, cx);
    if !projects.is_empty() {
        let after = all.iter().position(|(label, _)| label == AERE);
        let at = after.map_or(0, |at| at + 1);
        all.insert(at, ("Projects".to_owned(), Rc::new(projects)));
    }
    all
}

/// The headings, each with the names under it, before the list looks for the words.
#[cfg(all(test, feature = "test-support"))]
pub(crate) fn offers(
    store: &Entity<crate::store::AppStore>,
    typed: &str,
    cx: &App,
) -> Vec<(String, Vec<String>)> {
    let names = |entries: &Vec<Entry>| entries.iter().map(|e| e.name.to_string()).collect();
    let all = shown(&build(store, "", cx), store, typed, cx);
    all.iter()
        .map(|(label, entries)| (label.clone(), names(entries)))
        .collect()
}

fn comes_first(all: &mut Groups, label: &str) {
    if let Some(at) = all.iter().position(|(its, _)| its == label) {
        all[..=at].rotate_right(1);
    }
}

/// What shows before anything is typed: what is done most, and the chats used last. (The rest too, with Aere Agents' tools.)
fn at_first(mut all: Groups, extras: bool) -> Groups {
    comes_first(&mut all, AERE);
    if extras {
        return all;
    }
    let few = |(label, entries): (String, Rc<Vec<Entry>>)| {
        let so_many = match &*label {
            AERE => AERE_FIRST,
            CHATS => CHATS_FIRST,
            _ => return None,
        };
        let entries = entries.iter().take(so_many).cloned().collect();
        Some((label, Rc::new(entries)))
    };
    all.into_iter().filter_map(few).collect()
}

/// The sheet of paper that the list is on, drawn as the message box is, with one red mark before what is typed.
fn card(list: Command, cx: &App) -> impl gpui_kit::IntoElement {
    use gpui_kit::div;
    let p = crate::theme::Palette::of(cx);
    // It stands where the list has a magnifying glass, and covers it.
    let mark = div()
        .absolute()
        .top_0()
        .left(px(10.))
        .w(px(17.))
        .pl(px(2.))
        .h(px(24.))
        .flex()
        .items_center()
        .bg(p.background)
        .child(div().w(px(4.)).h(px(18.)).bg(p.red));
    // (Room for the shadow, which falls beside it.)
    let sheet = div()
        .relative()
        .p(px(6.))
        .child(crate::ink::sheet(p.foreground, &p))
        .child(div().relative().child(list).child(mark));
    div().pb(px(4.)).pr(px(4.)).child(sheet)
}

/// A row with a word on its right side that says what it does.
fn with_note(icon: IconName, name: &str, note: &'static str, cx: &App) -> gpui_kit::AnyElement {
    use gpui_kit::{IntoElement as _, div};
    let p = crate::theme::Palette::of(cx);
    let icon = gpui_kit::component::Icon::new(icon).text_color(p.muted_foreground);
    let note = (div().flex_none().text_sm())
        .text_color(p.muted_foreground)
        .child(note);
    gpui_kit::component::h_flex()
        .w_full()
        .gap_2()
        .items_center()
        .child(icon)
        .child(div().flex_1().min_w_0().truncate().child(name.to_owned()))
        .child(note)
        .into_any_element()
}

/// "↑ ↓ Navigate · Enter Select · Esc Close" under the list.
pub(crate) fn key_hints(cx: &App) -> gpui_kit::AnyElement {
    key_hints_with_back(cx, false)
}

/// The key hints, with "Backspace Back" when there's a step to go back to.
pub(crate) fn key_hints_with_back(cx: &App, back: bool) -> gpui_kit::AnyElement {
    use gpui_kit::component::Sizable as _;
    use gpui_kit::prelude::FluentBuilder as _;
    use gpui_kit::{IntoElement as _, div};
    let p = crate::theme::Palette::of(cx);
    let key = |child: gpui_kit::AnyElement| {
        div()
            .h(px(18.))
            .min_w(px(18.))
            .px(px(4.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.))
            .bg(p.muted)
            .border_1()
            .border_color(p.border)
            .text_color(p.foreground)
            .child(child)
    };
    let word = |w: &'static str| div().child(w).into_any_element();
    let icon = |i: IconName| {
        gpui_kit::component::Icon::new(i)
            .xsmall()
            .into_any_element()
    };
    let hint = |keys: Vec<gpui_kit::AnyElement>, what: &'static str| {
        gpui_kit::component::h_flex()
            .gap_1()
            .items_center()
            .children(keys.into_iter().map(key))
            .child(div().ml(px(2.)).child(what))
    };
    gpui_kit::component::h_flex()
        .w_full()
        .gap_4()
        .px_3()
        .py_2()
        .items_center()
        .border_t_1()
        .border_color(p.border)
        .text_xs()
        .text_color(p.muted_foreground)
        .child(hint(
            vec![icon(IconName::ArrowUp), icon(IconName::ArrowDown)],
            "Navigate",
        ))
        .child(hint(vec![word("Enter")], "Select"))
        .when(back, |d| d.child(hint(vec![word("Backspace")], "Back")))
        .child(hint(vec![word("Esc")], "Close"))
        .into_any_element()
}

/// Ask the core which threads' messages mention `query` (after a pause).
fn search_messages(
    found: &Entity<Found>,
    store: &Entity<crate::store::AppStore>,
    query: &str,
    window: &mut Window,
    cx: &mut App,
) {
    let query = query.trim().to_owned();
    let seq = found.update(cx, |f, _| {
        f.seq += 1;
        if query.chars().count() < 2 {
            f.hits.clear();
            f.query.clear();
        }
        f.seq
    });
    if query.chars().count() < 2 {
        window.refresh();
        return;
    }
    let Some(client) = store.read(cx).client() else {
        return;
    };
    let (found, store) = (found.clone(), store.clone());
    window
        .spawn(cx, async move |cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(140))
                .await;
            if cx.update(|_, cx| found.read(cx).seq != seq).unwrap_or(true) {
                return;
            }
            let result = client
                .request(loft_protocol::Request::SearchThreads {
                    query: query.clone(),
                    limit: 30,
                })
                .await;
            let _ = cx.update(|window, cx| {
                if found.read(cx).seq != seq {
                    return;
                }
                let titles: std::collections::HashMap<_, _> = store
                    .read(cx)
                    .workspace
                    .threads
                    .iter()
                    .map(|t| (t.id.clone(), t.title.clone()))
                    .collect();
                let hits = match result {
                    Ok(loft_protocol::Response::SearchHits { hits }) => hits
                        .into_iter()
                        .filter_map(|h| Some((titles.get(&h.thread_id)?.clone(), h)))
                        // Those already show under Chats.
                        .filter(|(title, _)| !title.to_lowercase().contains(&query.to_lowercase()))
                        .map(|(title, h)| (h, title))
                        .collect(),
                    _ => Vec::new(),
                };
                found.update(cx, |f, _| {
                    f.hits = hits;
                    f.query = query;
                });
                window.refresh();
            });
        })
        .detach();
}

/// A thread in the palette: its agent's logo, title and project.
fn thread_row(
    title: &str,
    project: &str,
    harness: &HarnessId,
    fork: bool,
    branch: bool,
    cx: &App,
) -> gpui_kit::AnyElement {
    use gpui_kit::component::Sizable as _;
    use gpui_kit::{IntoElement as _, Styled as _, div, prelude::FluentBuilder as _};
    let p = crate::theme::Palette::of(cx);
    let mark = |icon: IconName| {
        gpui_kit::component::Icon::new(icon)
            .xsmall()
            .text_color(p.faint_foreground)
    };
    gpui_kit::component::h_flex()
        .w_full()
        .gap_2()
        .items_center()
        .child(crate::brand::agent_logo(harness.as_str(), px(15.), &p))
        .child(div().min_w_0().truncate().child(title.to_owned()))
        .when(fork, |d| d.child(mark(IconName::GitFork)))
        .when(branch, |d| d.child(mark(IconName::GitBranch)))
        .child(
            div()
                .flex_none()
                .text_sm()
                .text_color(p.muted_foreground)
                .child(project.to_owned()),
        )
        .into_any_element()
}

/// The palette rows for message hits.
fn message_entries(found: &Entity<Found>, cx: &App) -> Vec<Entry> {
    let found = found.read(cx);
    found
        .hits
        .iter()
        .map(|(hit, title)| {
            let (hit2, title2) = (hit.clone(), title.clone());
            let (id, item) = (hit.thread_id.clone(), hit.item_id.clone());
            Entry {
                name: title.clone().into(),
                item: CommandItem::new()
                    .label(title.clone())
                    // It matched the query that found it.
                    .keywords([found.query.clone()])
                    .child(move |_, cx| message_row(&hit2, &title2, cx)),
                run: Rc::new(move |v, _, cx| {
                    let (id, item) = (id.clone(), item.clone());
                    v.store.update(cx, |s, cx| s.select_thread(id.clone(), cx));
                    let thread = v.store.update(cx, |s, cx| s.ensure_thread(&id, cx));
                    thread.update(cx, |t, cx| t.reveal(item, cx));
                }),
            }
        })
        .collect()
}

fn message_row(hit: &loft_protocol::SearchHit, title: &str, cx: &App) -> gpui_kit::AnyElement {
    use gpui_kit::{FontWeight, IntoElement as _, Styled as _, div};
    let p = crate::theme::Palette::of(cx);
    let text = hit.snippet.clone();
    let ok = hit.start <= hit.end
        && hit.end <= text.len()
        && text.is_char_boundary(hit.start)
        && text.is_char_boundary(hit.end);
    let styled = gpui_kit::StyledText::new(text).with_highlights(ok.then(|| {
        (
            hit.start..hit.end,
            gpui_kit::HighlightStyle {
                color: Some(p.foreground),
                font_weight: Some(FontWeight::SEMIBOLD),
                background_color: Some(p.accent.opacity(0.22)),
                ..Default::default()
            },
        )
    }));
    gpui_kit::component::h_flex()
        .w_full()
        .gap_2()
        .items_center()
        .child(
            gpui_kit::component::Icon::new(if hit.from_user {
                IconName::User
            } else {
                IconName::MessageSquare
            })
            .text_color(p.muted_foreground),
        )
        .child(
            gpui_kit::component::v_flex()
                .flex_1()
                .min_w_0()
                .child(div().truncate().child(title.to_owned()))
                .child(
                    div()
                        .truncate()
                        .text_xs()
                        .text_color(p.muted_foreground)
                        .child(styled),
                ),
        )
        .into_any_element()
}

/// What Aere Agents has that today's app doesn't.
fn tools(store: &crate::store::AppStore) -> Vec<Entry> {
    let inbox_count = crate::inbox::attention_count(store);
    let inbox_label = if inbox_count > 0 {
        format!("Needs-attention inbox ({inbox_count})")
    } else {
        "Needs-attention inbox".to_owned()
    };
    let mut app = vec![
        entry(
            inbox_label,
            IconName::Inbox,
            Some(Box::new(OpenInbox)),
            |v, _, cx| v.open_inbox(cx),
        ),
        entry(
            "Kanban thread board",
            IconName::Columns3,
            Some(Box::new(OpenBoard)),
            |v, _, cx| v.open_board(cx),
        ),
        entry("Artifacts", IconName::Layers, None, |v, _, cx| {
            v.open_artifacts(cx)
        }),
        entry("Automations", IconName::CalendarClock, None, |v, _, cx| {
            v.open_automations(cx)
        }),
        entry(
            "Quick side-chat (/btw)…",
            IconName::Sparkles,
            Some(Box::new(OpenBtw)),
            |v, window, cx| v.open_btw(None, window, cx),
        ),
        entry(
            "Rules, skills & MCP servers…",
            IconName::Layers,
            Some(Box::new(OpenContextInspector)),
            |v, window, cx| v.open_context_inspector(window, cx),
        ),
        entry(
            "Start thread from GitHub issue…",
            IconName::CircleDot,
            Some(Box::new(OpenIssues)),
            |v, window, cx| v.open_issue_picker(window, cx),
        ),
        entry(
            "Prompt library…",
            IconName::BookOpen,
            Some(Box::new(OpenPromptLibrary)),
            |v, window, cx| v.open_prompt_library(false, window, cx),
        ),
        entry(
            "Select several chats",
            IconName::ListChecks,
            None,
            |v, _, cx| v.picks_several(cx),
        ),
        entry(
            "Save current draft as prompt…",
            IconName::BookmarkPlus,
            None,
            |v, window, cx| v.open_prompt_library(true, window, cx),
        ),
        entry(
            "Run verification checks (/verify)",
            IconName::Play,
            None,
            |v, window, cx| v.run_verify(window, cx),
        ),
        entry(
            "New thread",
            IconName::SquarePen,
            Some(Box::new(NewThread)),
            |v, _, cx| v.new_thread(None, None, cx),
        ),
        entry(
            "New pane",
            IconName::Columns2,
            Some(Box::new(NewTab)),
            |v, _, cx| v.new_pane(cx),
        ),
        entry(
            "Add project from…",
            IconName::FolderPlus,
            Some(Box::new(AddProject)),
            |v, window, cx| crate::new_in::open_sources(cx.entity(), &v.store, window, cx),
        ),
        entry(
            "Show files",
            IconName::FolderTree,
            Some(Box::new(ShowFiles)),
            |v, w, cx| v.show_tab(Tab::Files, w, cx),
        ),
        entry(
            "Show changes",
            IconName::GitCompare,
            Some(Box::new(ShowChanges)),
            |v, w, cx| v.show_tab(Tab::Changes, w, cx),
        ),
        entry(
            "Toggle terminal",
            IconName::PanelBottom,
            Some(Box::new(ToggleTerminal)),
            |v, w, cx| v.toggle_terminal(w, cx),
        ),
        entry(
            "Show terminal in side panel",
            IconName::SquareTerminal,
            Some(Box::new(ShowTerminal)),
            |v, w, cx| v.show_tab(Tab::Terminal, w, cx),
        ),
        entry(
            "Show browser",
            IconName::Globe,
            Some(Box::new(ShowBrowser)),
            |v, w, cx| v.show_tab(Tab::Browser, w, cx),
        ),
        entry(
            "Toggle light/dark",
            IconName::Moon,
            Some(Box::new(ToggleTheme)),
            |_, _, cx| crate::theme::toggle_mode(cx),
        ),
    ];
    // Simulators and emulators go where the browser may (ADR-0020).
    if store.pages_allowed() {
        app.push(entry(
            "Show device (simulator or emulator)",
            IconName::Smartphone,
            Some(Box::new(ShowDevice)),
            |v, w, cx| v.show_tab(Tab::Device, w, cx),
        ));
    }
    // Another computer's Aere Agents opens in a window of the desktop app.
    if !crate::host::IS_WEB {
        app.insert(
            4,
            entry(
                "Connect to another computer over SSH…",
                IconName::Server,
                Some(Box::new(ConnectToComputer)),
                |_, window, cx| crate::remote::open(window, cx),
            ),
        );
    }
    app
}

fn build(store: &Entity<crate::store::AppStore>, selected_text: &str, cx: &App) -> Groups {
    // Aere Agents' own tools.
    let extras = crate::theme::extras(cx);
    let store_entity = store.clone();
    let store = store.read(cx);
    let selected = store
        .active_thread()
        .and_then(|id| store.workspace.threads.iter().find(|t| &t.id == id))
        .cloned();
    let mut groups = Vec::new();
    let mut messages = Vec::new();
    let beside = match extras {
        true => extras::beside(store),
        false => Vec::new(),
    };
    let mut more = Vec::new();

    // Threads, most recent first (the workspace keeps that order).
    // Those of projects that were put away come last.
    let away = store.away();
    let (put_away, open): (Vec<_>, Vec<_>) = (store.workspace.threads.iter())
        .filter(|t| t.status != ThreadStatus::Archived)
        // (A project's own is its page, which has a row of its own.)
        .filter(|t| !t.is_coordinator())
        .filter(|t| t.is_started() || t.parent.is_some() || t.draft_text().is_some())
        .partition(|t| away.contains(&t.project_id));
    let threads: Vec<Entry> = open
        .into_iter()
        .chain(put_away)
        .map(|t| {
            let project = store
                .workspace
                .projects
                .iter()
                .find(|p| p.id == t.project_id)
                .map(|p| p.name.clone())
                .unwrap_or_default();
            let mut keywords = vec![project.clone(), harness_name(&t.harness).to_owned()];
            keywords.extend(t.workspace.branch().map(str::to_owned));
            let id = t.id.clone();
            let (title, harness) = (store.title_of(t), t.harness.clone());
            let (fork, branch) = (t.parent.is_some(), t.workspace.branch().is_some());
            let name = SharedString::from(format!("{title} — {project}"));
            Entry {
                name: name.clone(),
                item: CommandItem::new()
                    .label(name)
                    .keywords(keywords)
                    .child(move |_, cx| thread_row(&title, &project, &harness, fork, branch, cx)),
                run: Rc::new(move |v, _, cx| {
                    let id = id.clone();
                    v.store.update(cx, |s, cx| s.select_thread(id, cx));
                }),
            }
        })
        .collect();
    if !threads.is_empty() {
        groups.push((CHATS.to_owned(), Rc::new(threads)));
    }

    if let Some(t) = selected {
        let running = matches!(
            t.status,
            ThreadStatus::Running | ThreadStatus::WaitingApproval
        );
        let mut items = Vec::new();
        // Only while something is selected in the conversation.
        if !selected_text.is_empty() {
            let text = selected_text.to_owned();
            items.push(entry(
                "Quote selection in message",
                IconName::TextQuote,
                Some(Box::new(QuoteSelection)),
                move |v, window, cx| v.quote_text(&text, window, cx),
            ));
        }
        if running || t.starts_again || !t.waiting_on.is_empty() {
            items.push(entry(
                "Stop",
                IconName::Square,
                Some(Box::new(Interrupt)),
                |v, window, cx| v.interrupt(window, cx),
            ));
        }
        // The project's actions (`.aere-agents/config.toml`).
        for action in store.thread_actions(&t.id).iter().filter(|_| extras) {
            let (id, name) = (t.id.clone(), action.name.clone());
            let mut e = entry(
                format!("Run: {}", action.name),
                action.icon,
                None,
                move |v, window, cx| v.run_action(id.clone(), name.clone(), window, cx),
            );
            e.item = e
                .item
                .keywords(["action".to_owned(), action.command.clone()]);
            items.push(e);
        }
        // (Not of a project's own chat, of which there is one.)
        let agents = (extras && !t.is_coordinator()).then(|| store.available_harnesses_all());
        for (h, name) in agents.into_iter().flatten() {
            let id = t.id.clone();
            items.push(entry(
                format!("Fork with {name}"),
                IconName::GitFork,
                None,
                move |v, _, cx| {
                    let id = id.clone();
                    let h = h.clone();
                    v.store
                        .update(cx, |s, cx| s.fork_thread(id, HarnessId(h), None, cx));
                },
            ));
        }
        if let ThreadWorkspace::Worktree { base, .. } = &t.workspace
            && !running
            && extras
        {
            let id = t.id.clone();
            items.push(entry(
                format!("Merge into {base}"),
                IconName::GitMerge,
                None,
                move |v, window, cx| {
                    crate::workspace::bring_in::ask(id.clone(), &v.store, window, cx);
                },
            ));
            let id = t.id.clone();
            items.push(entry(
                "Create pull request",
                IconName::GitPullRequest,
                None,
                move |v, _, cx| {
                    let id = id.clone();
                    v.store.update(cx, |s, cx| s.create_pull_request(id, cx));
                },
            ));
            if t.landed {
                let id = t.id.clone();
                items.push(entry(
                    "Clean up worktree",
                    IconName::Trash,
                    None,
                    move |v, _, cx| {
                        let id = id.clone();
                        v.store.update(cx, |s, cx| s.clean_up_worktree(id, cx));
                    },
                ));
            }
        }
        if extras && t.pull_request.is_some() {
            items.push(entry(
                "Inspect pull request / fix CI & reviews",
                IconName::GitPullRequest,
                None,
                |v, window, cx| v.open_pr_dialog(window, cx),
            ));
        }
        if let ThreadWorkspace::Released { tip: Some(_), .. } = &t.workspace {
            let id = t.id.clone();
            items.push(entry(
                "Restore branch",
                IconName::GitBranch,
                None,
                move |v, _, cx| {
                    let id = id.clone();
                    v.store.update(cx, |s, cx| s.restore_branch(id, cx));
                },
            ));
        }
        if extras {
            items.extend(extras::of_chat(store, &t, cx));
        }
        if store.voice.enabled {
            items.push(entry(
                "Dictate",
                IconName::Mic,
                Some(Box::new(Dictate)),
                |v, window, cx| v.toggle_dictation(window, cx),
            ));
        }
        // (A project keeps its own chat.)
        if !t.is_coordinator() {
            let id = t.id.clone();
            let (words, icon) = match t.number() {
                Some(_) => ("Resolve thread", IconName::Check),
                None => ("Archive chat", IconName::Archive),
            };
            items.push(entry(words, icon, None, move |v, _, cx| {
                let id = id.clone();
                v.store.update(cx, |s, cx| s.set_done(id, true, cx));
            }));
        }
        groups.push(("This chat".to_owned(), Rc::new(items)));
        if extras {
            messages = extras::messages(&store_entity, store, &t, cx);
            more = extras::more(&store_entity, store, &t, cx);
        }
    }

    let mut app = vec![
        entry(
            "New chat",
            IconName::SquarePen,
            Some(Box::new(NewChat)),
            |v, _, cx| v.store.update(cx, |s, cx| s.new_chat(None, cx)),
        ),
        entry(
            "New project…",
            IconName::FolderPlus,
            Some(Box::new(NewProject)),
            |v, window, cx| v.new_project(vec![], None, window, cx),
        ),
        entry(
            "Settings",
            IconName::Settings,
            Some(Box::new(OpenSettings)),
            |v, _, cx| v.open_settings(cx),
        ),
        entry("Report a Bug…", IconName::Bug, None, |_, window, cx| {
            crate::help::open(crate::help::Topic::ReportBug, window, cx)
        }),
        entry("Tips", IconName::Sparkles, None, |_, window, cx| {
            crate::help::open(crate::help::Topic::Tips, window, cx)
        }),
        entry("Learn Aere", IconName::BookOpen, None, |_, window, cx| {
            crate::help::open(crate::help::Topic::Learn, window, cx)
        }),
    ];
    if extras {
        app.extend(tools(store));
    }
    app.extend([
        entry(
            "New window",
            IconName::Plus,
            Some(Box::new(NewWindow)),
            |_, _, cx| {
                crate::windows::open(None, crate::windows::Placement::Window, cx);
            },
        ),
        entry(
            "Toggle sidebar",
            IconName::PanelLeft,
            Some(Box::new(ToggleSidebar)),
            |v, _, cx| {
                v.sidebar_open = !v.sidebar_open;
                cx.notify();
            },
        ),
        entry(
            "Go to sidebar",
            IconName::PanelLeft,
            Some(Box::new(GoToSidebar)),
            |v, window, cx| v.go_to_sidebar(window, cx),
        ),
        entry(
            "Toggle panel",
            IconName::PanelRight,
            Some(Box::new(TogglePanel)),
            |v, w, cx| {
                v.toggle_panel(w, cx);
                cx.notify();
            },
        ),
        entry(
            "Zoom in",
            IconName::ZoomIn,
            Some(Box::new(ChatZoomIn)),
            |v, _, cx| v.zoom_chats(Step::In, cx),
        ),
        entry(
            "Zoom out",
            IconName::ZoomOut,
            Some(Box::new(ChatZoomOut)),
            |v, _, cx| v.zoom_chats(Step::Out, cx),
        ),
        entry(
            "Actual size",
            IconName::Search,
            Some(Box::new(ChatActualSize)),
            |v, _, cx| v.zoom_chats(Step::Actual, cx),
        ),
    ]);
    groups.push((AERE.to_owned(), Rc::new(app)));

    // Projects: start a thread in one.
    let mut projects: Vec<Entry> = store
        .workspace
        .projects
        .iter()
        .filter(|p| !store.is_chats(p) && !p.is_archived)
        .map(|p| {
            let id = p.id.clone();
            let mut e = entry(
                format!("New thread in {}", p.name),
                IconName::FolderOpen,
                None,
                move |v, _, cx| v.new_thread(Some(id.clone()), None, cx),
            );
            e.item = e
                .item
                .keywords(["project".to_owned(), crate::workspace::folders_of(p)]);
            e
        })
        .collect();
    if extras {
        projects.extend(extras::pins(store));
    }
    if !projects.is_empty() {
        groups.push(("In a project".to_owned(), Rc::new(projects)));
    }

    // Settings: each opens its page.
    let mut settings: Vec<Entry> = crate::settings::findable()
        .map(|f| {
            let store = store_entity.clone();
            let mut e = entry(
                match f.section.label() {
                    // (The page itself.)
                    page if page == f.label => page.to_owned(),
                    page => format!("{page} › {}", f.label),
                },
                f.section.icon(),
                None,
                move |_, _, cx| crate::settings::open_at(store.clone(), f, cx),
            );
            e.item = e.item.keywords(
                std::iter::once("settings".to_owned())
                    .chain(f.keywords.split(' ').map(str::to_owned)),
            );
            e
        })
        .collect();
    for &(id, name) in crate::settings::agents() {
        let store = store_entity.clone();
        let mut e = entry(
            format!("AI Agents › {name}"),
            IconName::Bot,
            None,
            move |_, _, cx| crate::settings::open_agent(store.clone(), id, cx),
        );
        e.item = e.item.keywords(
            [
                "settings",
                "agent",
                "model",
                "effort",
                "permissions",
                "binary",
                "environment",
            ]
            .map(str::to_owned),
        );
        settings.push(e);
    }
    groups.push(("Settings".to_owned(), Rc::new(settings)));

    // Themes: switch at once.
    let current = crate::theme::palette_id(cx);
    let paths = store.paths().clone();
    let themes: Vec<Entry> = crate::themes::all(&paths.home)
        .into_iter()
        .map(|t| {
            let (id, paths) = (t.id.clone(), paths.clone());
            let mut e = entry(
                format!("Theme: {}", t.name),
                IconName::Palette,
                None,
                move |_, _, cx| {
                    let value = loft_config::SettingValue::Str(id.clone());
                    if crate::host::write_setting(&paths, &["ui", "palette"], value).is_ok() {
                        crate::theme::reload_if_changed(cx);
                    }
                },
            );
            e.item = e
                .item
                .keywords(["theme", "colours", "colors", "appearance"].map(str::to_owned))
                .checked(current.as_deref() == Some(t.id.as_str()));
            e
        })
        .collect();
    if extras {
        groups.push(("Themes".to_owned(), Rc::new(themes)));
    }
    if !more.is_empty() {
        groups.push(("More for this thread".to_owned(), Rc::new(more)));
    }
    if !messages.is_empty() {
        groups.push(("In this chat".to_owned(), Rc::new(messages)));
    }
    if !beside.is_empty() {
        groups.push(("Beside this chat".to_owned(), Rc::new(beside)));
    }
    groups
}
