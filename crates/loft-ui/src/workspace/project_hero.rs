//! A project's page before its first message, as today's app has it: the words and Cue over the box, under it where its threads work and the way to
//! change that. And the room that its side panel leaves the box where it lies over the chat.

use super::*;
use gpui_kit::{Element, GlobalElementId, InspectorElementId, LayoutId, Style};
use loft_protocol::Project;
use std::cell::Cell;
use std::rc::Rc;

/// Of the room that is left, this much goes over it all.
pub(super) const OVER: f32 = 0.45;
/// Less than this beside the panel is no place for a box: it stays where it is, under the panel.
pub(super) const LEAST: f32 = 250.;
/// With so much beside it a box is easy to write in. Until there is, the two share the room.
pub(super) const EASY: f32 = 340.;

/// Where a project's threads work, in a few words.
fn folder_line(project: &Project) -> String {
    match project.folders.as_slice() {
        [] => "No folder · a scratch folder".to_owned(),
        [folder] => {
            let name = crate::command_text::line(folder.name(), 60);
            match (folder.is_git, folder.own_copy) {
                (false, _) => name,
                (true, true) => format!("{name} · own copy per thread"),
                (true, false) => format!("{name} · works in the folder"),
            }
        }
        folders => format!("{} folders", folders.len()),
    }
}

/// Under the box: where threads work, a bar, and what leads to the Context tab.
pub(super) fn under_the_box(
    project: &Project,
    p: &Palette,
    cx: &Context<WorkspaceView>,
) -> AnyElement {
    h_flex()
        .debug_selector(|| "where threads work".into())
        .w_full()
        .min_w_0()
        .pt(px(10.))
        .justify_center()
        .items_center()
        .gap(px(8.))
        .text_size(px(13.))
        .text_color(p.muted_foreground)
        .child(
            div()
                .debug_selector(|| "the folder line".into())
                .min_w_0()
                .truncate()
                .child(folder_line(project)),
        )
        .child(
            div()
                .flex_none()
                .w(px(1.))
                .h(px(14.))
                .bg(p.foreground.opacity(0.26)),
        )
        .child(
            div()
                .id("change-in-context")
                .debug_selector(|| "change in context".into())
                .flex_none()
                .cursor_pointer()
                .hover(|d| d.text_color(p.foreground).underline())
                .says("Change in Context")
                .child("Change in Context")
                .claims_press()
                .on_click(cx.listener(|this, _, window, cx| this.show_context(window, cx))),
        )
        .into_any_element()
}

/// How much of the chat's right side its panel covers, as far as the message box should make room for it. `width` and `shows`: the panel's, and
/// how much of it is out just now.
pub(super) fn covered(room: f32, width: f32, shows: f32) -> f32 {
    match room - width >= LEAST {
        true => width * shows,
        false => 0.,
    }
}

impl WorkspaceView {
    /// Never away, as `show_tab` would when it is there.
    fn show_context(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_panel();
        self.panel
            .update(cx, |panel, cx| panel.show(Tab::Context, window, cx));
        cx.notify();
    }

    /// The page shown is that of a project nobody has written to yet.
    pub(super) fn is_new_project(&self, thread: &ThreadState) -> bool {
        thread.model.as_ref().is_some_and(|model| {
            model.thread.is_coordinator() && model.items.is_empty() && model.queue.is_empty()
        })
    }
}

/// As wide as what the panel covers. How wide that is follows from what is worked out after the chat was made, so it is looked up when the
/// window is laid out.
pub(super) struct Covered(pub Rc<Cell<f32>>);

impl IntoElement for Covered {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Covered {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<gpui_kit::ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = px(self.0.get()).into();
        style.flex_shrink = 0.;
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: gpui_kit::Bounds<gpui_kit::Pixels>,
        _: &mut (),
        _: &mut Window,
        _: &mut App,
    ) {
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: gpui_kit::Bounds<gpui_kit::Pixels>,
        _: &mut (),
        _: &mut (),
        _: &mut Window,
        _: &mut App,
    ) {
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use loft_protocol::WorkFolder;

    fn project(folders: &[(&str, bool, bool)]) -> Project {
        Project {
            folders: (folders.iter())
                .map(|&(path, is_git, own_copy)| WorkFolder {
                    path: path.into(),
                    is_git,
                    own_copy,
                })
                .collect(),
            ..serde_json::from_value(serde_json::json!({
                "id": "p", "name": "Garden", "root_path": "/g", "created_at_ms": 0
            }))
            .unwrap()
        }
    }

    #[test]
    fn it_says_where_threads_work() {
        let line = |folders: &[_]| folder_line(&project(folders));
        assert_eq!(line(&[]), "No folder · a scratch folder");
        assert_eq!(
            line(&[("/src/garden", true, true)]),
            "garden · own copy per thread"
        );
        assert_eq!(
            line(&[("/src/garden", true, false)]),
            "garden · works in the folder"
        );
        // Without saved versions there is only one way.
        assert_eq!(line(&[("/src/garden", false, true)]), "garden");
        let two = [("/a", true, true), ("/b", false, false)];
        assert_eq!(line(&two), "2 folders");
        // A folder's name is anybody's.
        let long = format!("/src/a\u{202e}b\nc{}", "d".repeat(200));
        let shown = line(&[(&long, false, false)]);
        assert!(shown.chars().count() <= 61, "{shown}");
        assert!(!shown.contains(['\u{202e}', '\n']), "{shown:?}");
    }

    /// The box is moved aside as the panel comes, unless what is left is too little for one.
    #[test]
    fn the_box_gives_way_where_it_can() {
        assert_eq!(covered(756., 420., 1.), 420.);
        assert_eq!(covered(756., 420., 0.5), 210.);
        assert_eq!(covered(756., 420., 0.), 0.);
        assert_eq!(covered(660., 420., 1.), 0.);
    }
}
