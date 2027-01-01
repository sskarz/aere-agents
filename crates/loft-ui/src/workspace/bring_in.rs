// Changed for Aere Agents: new here.
//! Bringing the work of a thread's copy into its project's folder. It is looked at first, and asked about.

use crate::buttons;
use crate::store::{AppStore, StoreEvent};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::dialog::{DialogAction, DialogClose, DialogFooter};
use gpui_kit::{App, Entity, ParentElement as _, Window};
use loft_protocol::{MergeLook, Request, Response, ThreadId};
use std::cell::Cell;
use std::rc::Rc;
use web_time::Duration;

/// A name of a branch, a folder or a file, at the longest.
const NAME: usize = 120;
/// So many files are named that both changed.
const FILES: usize = 3;

/// It may come under a Return that picked it, or while the person writes: that one, pressed twice or held, doesn't say yes. (A key that is held
/// comes again after a second at the latest, then faster.)
const WAIT: Duration = Duration::from_millis(1_100);

pub(crate) fn ask(
    thread_id: ThreadId,
    store: &Entity<AppStore>,
    window: &mut Window,
    cx: &mut App,
) {
    let handle = window.window_handle();
    let body = Request::LookAtMerge {
        thread_id: thread_id.clone(),
    };
    let entity = store.clone();
    store.update(cx, |store, cx| {
        store.request_result(body, cx, move |store, result, cx| {
            let look = match result {
                Ok(Response::Merge { look }) => look,
                Ok(_) => return,
                Err(err) => return says(err.message, true, cx),
            };
            if look.is_nothing {
                super::thread_safety::forget(&entity, &thread_id);
                let nothing = "There's nothing new on that thread's branch to bring in.";
                return says(nothing.into(), false, cx);
            }
            let work = match store.workspace.thread(&thread_id).map(|t| t.number()) {
                None => return,
                Some(Some(number)) => format!("t{number}'s work"),
                Some(None) => "this chat's work".into(),
            };
            let check = super::thread_safety::Check::of(&look);
            super::thread_safety::remember(&entity, &thread_id, check);
            if !look.conflicts.is_empty() {
                return says(in_both(&work, &look), true, cx);
            }
            let store = cx.entity();
            // (Out of the store's update: the window reads it.)
            cx.defer(move |cx| {
                _ = handle.update(cx, |_, window, cx| {
                    confirm(thread_id, &work, &look, store, window, cx)
                });
            });
        });
    });
}

fn says(message: String, error: bool, cx: &mut gpui_kit::Context<AppStore>) {
    cx.emit(StoreEvent::Notify { message, error });
}

fn name(text: &str) -> String {
    crate::command_text::words_on_a_line(text, NAME)
}

fn in_both(work: &str, look: &MergeLook) -> String {
    let mut files: Vec<_> = look.conflicts.iter().take(FILES).map(|f| name(f)).collect();
    if look.conflicts.len() > FILES {
        files.push("more".into());
    }
    let last = files.pop().unwrap_or_default();
    let files = match files.is_empty() {
        true => last,
        false => format!("{} and {last}", files.join(", ")),
    };
    let base = name(&look.base);
    format!("Couldn't bring {work} in: it and {base} changed the same lines in {files}.")
}

/// "4 commits and 1 file nobody committed".
fn amount(look: &MergeLook) -> String {
    let commits = match look.commits {
        0 => None,
        1 => Some("1 commit".to_owned()),
        n => Some(format!("{n} commits")),
    };
    let files = match look.uncommitted {
        0 => None,
        1 => Some("1 file nobody committed".to_owned()),
        n => Some(format!("{n} files nobody committed")),
    };
    let both: Vec<_> = commits.into_iter().chain(files).collect();
    both.join(" and ")
}

fn question(look: &MergeLook) -> String {
    let (branch, base) = (name(&look.branch), name(&look.base));
    let folder = name(&super::tilde_path_str(&look.folder));
    let amount = amount(look);
    format!(
        "Its branch {branch} ({amount}) goes into {base} in {folder} as one commit. Nothing is pushed."
    )
}

fn confirm(
    thread_id: ThreadId,
    work: &str,
    look: &MergeLook,
    store: Entity<AppStore>,
    window: &mut Window,
    cx: &mut App,
) {
    let title = format!("Bring {work} into {}?", name(&look.base));
    let question = question(look);
    let from = Rc::new(Cell::new(cx.background_executor().now() + WAIT));
    window.open_dialog(cx, move |dialog, _, _| {
        let (store, thread_id, from) = (store.clone(), thread_id.clone(), from.clone());
        dialog
            .centered()
            .title(crate::reader::title(title.clone()))
            .child(crate::reader::text(question.clone()))
            .footer(
                DialogFooter::new()
                    .child(DialogClose::new().child(buttons::soft("cancel").label("Cancel")))
                    .child(DialogAction::new().child(buttons::main("ok").label("Bring In"))),
            )
            .on_ok(move |_, _, cx| {
                let now = cx.background_executor().now();
                if now < from.get() {
                    from.set(from.get().max(now + crate::just_came::ALL));
                    return false;
                }
                let thread_id = thread_id.clone();
                store.update(cx, |store, cx| store.merge_thread(thread_id, cx));
                true
            })
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_says_what_comes_along_and_where_it_goes() {
        let look = MergeLook {
            branch: "aere/tulips".into(),
            base: "main".into(),
            folder: "/code/garden".into(),
            commits: 4,
            uncommitted: 1,
            ..MergeLook::default()
        };
        assert_eq!(
            question(&look),
            "Its branch aere/tulips (4 commits and 1 file nobody committed) goes into main in /code/garden as one commit. Nothing is \
             pushed."
        );
        let some = |commits, uncommitted| {
            amount(&MergeLook {
                commits,
                uncommitted,
                ..look.clone()
            })
        };
        assert_eq!(some(1, 0), "1 commit");
        assert_eq!(some(0, 2), "2 files nobody committed");
        let both = |files: &[&str]| {
            let conflicts = files.iter().map(|&f| f.to_owned()).collect();
            let look = MergeLook {
                conflicts,
                ..look.clone()
            };
            in_both("t3's work", &look)
        };
        assert_eq!(
            both(&["a.rs"]),
            "Couldn't bring t3's work in: it and main changed the same lines in a.rs."
        );
        assert!(both(&["a", "b", "c", "d"]).ends_with("in a, b, c and more."));
    }
}
