// Changed for Aere Agents: new here.
//! What stands around the words in the message box: the messages that wait over it, the menu behind its +, and Send beside
//! Stop.

use super::message_box::Way;
use super::{DraggedQueued, WorkspaceView, round_button};
use crate::press::ClaimsPress as _;
use crate::theme::Palette;
use aere_box::queue::Style;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::TextareaState;
use gpui_kit::component::popover::Popover;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, h_flex, v_flex};
use gpui_kit::{
    AnyElement, AppContext as _, Context, Entity, FontWeight, InteractiveElement as _,
    IntoElement as _, ParentElement as _, SharedString, StatefulInteractiveElement as _,
    Styled as _, div, prelude::FluentBuilder as _, px, svg,
};
use loft_protocol::{QueuedMessage, ThreadId};

/// One line of a message that waits, at most.
const MOST_SHOWN: usize = 300;

/// What a queued message is called, in its agent's own words.
fn tag(ways: Option<Style>, can_steer: bool) -> &'static str {
    match ways {
        Some(_) if !can_steer => "After this turn",
        Some(ways) => ways.after_turn,
        None => "Queued",
    }
}

/// "fix the login  · 2 files".
fn line(message: &QueuedMessage) -> String {
    let (said, threads) = crate::thread_ref::split(&message.text);
    let mut line = crate::command_text::line(&said, MOST_SHOWN);
    let counts = [
        ("thread", threads.len()),
        ("file", message.attachments.len()),
    ];
    for (what, count) in counts {
        match count {
            0 => {}
            1 => line.push_str(&format!("  · 1 {what}")),
            n => line.push_str(&format!("  · {n} {what}s")),
        }
    }
    line
}

impl WorkspaceView {
    /// The person's messages that wait, over the box: a line each, to send now, to change or to drop.
    pub(super) fn queue_field(
        &self,
        thread_id: &ThreadId,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let waiting = self.waiting(thread_id, cx);
        if waiting.is_empty() {
            return None;
        }
        let ways = self.ways(thread_id, cx);
        let can_steer = (self.store.read(cx).workspace.thread(thread_id))
            .is_some_and(|t| crate::model_picker::can_steer(&t.harness));
        let can_send = ways.is_some() || can_steer || !self.is_running(thread_id, cx);
        let count = waiting.len();
        let rows = waiting.into_iter().enumerate().map(|(ix, message)| {
            let id = message.id;
            let link = |name: &'static str, words: &'static str, says: &'static str| {
                let hover = p.foreground;
                div()
                    .id(SharedString::from(format!("queued-{name}-{ix}")))
                    .debug_selector(move || format!("queued-{name}-{ix}"))
                    .aria_label(says)
                    .role(gpui_kit::Role::Button)
                    .flex_none()
                    .px(px(2.))
                    .text_size(px(12.5))
                    .text_color(p.muted_foreground)
                    .cursor_pointer()
                    .hover(move |d| d.text_color(hover).underline())
                    .child(words)
                    .claims_press()
            };
            let thread = thread_id.clone();
            let send = link("send", "Send now", "Send this queued message now").on_click(
                cx.listener(move |this, _, _, cx| {
                    let has_ways = this.ways(&thread, cx).is_some();
                    this.store.update(cx, |s, cx| match has_ways {
                        true => s.send_queue_now(thread.clone(), Some(id), cx),
                        false => s.send_queued_now(thread.clone(), id, cx),
                    });
                }),
            );
            let thread = thread_id.clone();
            let edit = link("edit", "Edit", "Put this queued message back in the box").on_click(
                cx.listener(move |this, _, window, cx| this.edit_queued(&thread, id, window, cx)),
            );
            let thread = thread_id.clone();
            let remove = link("drop", "×", "Remove this queued message").on_click(cx.listener(
                move |this, _, _, cx| this.store.update(cx, |s, cx| s.dequeue(&thread, id, cx)),
            ));
            let shown = line(&message);
            let drag = DraggedQueued {
                thread_id: thread_id.clone(),
                id,
                text: shown.clone(),
            };
            let thread = thread_id.clone();
            let over = p.hover;
            h_flex()
                .id(SharedString::from(format!("queued-{ix}")))
                .debug_selector(move || format!("queued-{ix}"))
                .h(px(28.))
                .gap(px(8.))
                .items_center()
                .child(
                    div()
                        .flex_none()
                        .text_size(px(12.))
                        .text_color(p.muted_foreground)
                        .child(tag(ways, can_steer)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(shown),
                )
                .when(can_send, |d| d.child(send))
                .child(edit)
                .child(remove)
                // One dragged onto another takes its place in line.
                .when(count > 1, |d| {
                    d.on_drag(drag, |d, _, _, cx| cx.new(|_| d.clone()))
                        .drag_over::<DraggedQueued>(move |d, _, _, _| d.bg(over))
                        .on_drop(cx.listener(move |this, dragged: &DraggedQueued, _, cx| {
                            if dragged.thread_id == thread {
                                let from = dragged.id;
                                this.store
                                    .update(cx, |s, cx| s.move_queued(&thread, from, id, cx));
                            }
                        }))
                })
        });
        let rows: Vec<_> = rows.collect();
        Some(
            v_flex()
                .id("queue")
                .aria_label("Queued messages")
                .mb(px(6.))
                .px(px(14.))
                .py(px(5.))
                // Ten of them, then they scroll: the box stays in the window.
                .max_h(px(290.))
                .overflow_y_scroll()
                .rounded(px(12.))
                .bg(p.muted)
                .children(rows)
                .into_any_element(),
        )
    }

    /// The line a command left over the box.
    pub(super) fn note_line(&self, thread_id: &ThreadId, p: &Palette) -> Option<AnyElement> {
        let note = self.note_in(thread_id)?;
        let color = if note.is_problem {
            p.red
        } else {
            p.muted_foreground
        };
        Some(
            div()
                .debug_selector(|| "box-note".into())
                .px(px(14.))
                .pb(px(6.))
                .text_size(px(12.5))
                .text_color(color)
                .child(note.text)
                .into_any_element(),
        )
    }

    /// The + of the box: Files and Photos.
    pub(super) fn add_button(
        &self,
        thread_id: &ThreadId,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let has_room = self.room_for_files(thread_id) > 0;
        let attach = crate::keymap::display("secondary-u");
        let tiles = [
            (
                "files",
                "Files",
                FILES,
                format!("Attach files ({attach})"),
                false,
            ),
            ("photos", "Photos", PHOTOS, "Attach photos".to_owned(), true),
        ];
        let (view, id, palette) = (cx.entity().downgrade(), thread_id.clone(), p.clone());
        let over_the_box = self.box_top.get().1;
        let trigger = Button::new("attach")
            .ghost()
            .cursor_pointer()
            .size(px(32.))
            .rounded(px(9.))
            .tooltip("Add files or photos")
            .child(
                Icon::new(IconName::Plus)
                    .size(px(18.))
                    .text_color(p.foreground),
            );
        #[cfg(all(test, feature = "test-support"))]
        let trigger = trigger.debug_selector(|| "attach".into());
        Popover::new("add-popover")
            .anchor(gpui_kit::Anchor::BottomLeft)
            // Over the box, whatever is written in it.
            .offset(over_the_box + px(5.))
            .appearance(false)
            .trigger(trigger)
            .content(move |_, _, cx| {
                let p = &palette;
                let popover = cx.entity().downgrade();
                let mut row = h_flex()
                    .debug_selector(|| "add-menu".into())
                    .relative()
                    .px(px(4.))
                    .py(px(5.))
                    .child(crate::ink::sheet(p.foreground, p));
                for (name, word, drawing, says, photos_only) in tiles.clone() {
                    let (view, id, popover) = (view.clone(), id.clone(), popover.clone());
                    let ink = if has_room {
                        p.foreground
                    } else {
                        p.faint_foreground
                    };
                    let hover = p.hover;
                    let tile = v_flex()
                        .id(name)
                        .debug_selector(move || format!("add-{name}"))
                        .role(gpui_kit::Role::Button)
                        .aria_label(says.clone())
                        .w(px(70.))
                        .h(px(52.))
                        .pt(px(4.))
                        .items_center()
                        .rounded(px(8.))
                        .text_color(ink)
                        .child(svg().data(drawing).size(px(26.)).text_color(ink))
                        .child(
                            div()
                                .pt(px(1.))
                                .text_size(px(11.))
                                .line_height(px(15.))
                                .font_weight(FontWeight::MEDIUM)
                                .child(word),
                        )
                        .tooltip(move |window, cx| Tooltip::new(says.clone()).build(window, cx));
                    row = row.child(tile.when(has_room, |d| {
                        d.cursor_pointer().hover(move |d| d.bg(hover)).on_click(
                            move |_, window, cx| {
                                let _ = popover.update(cx, |p, cx| p.dismiss(window, cx));
                                let _ = view.update(cx, |this, cx| {
                                    this.pick_files(id.clone(), photos_only, cx)
                                });
                            },
                        )
                    }));
                }
                row
            })
            .into_any_element()
    }

    /// Lies in the box and in its row of buttons, and sees how far the second is under the edge of the first.
    pub(super) fn sees_the_box(&self, is_box: bool) -> impl gpui_kit::IntoElement + use<> {
        let seen = self.box_top.clone();
        let see = move |bounds: gpui_kit::Bounds<gpui_kit::Pixels>, _: &mut _, _: &mut _| {
            let (top, under) = seen.get();
            seen.set(match is_box {
                true => (bounds.top(), under),
                false => (top, bounds.top() - top),
            });
        };
        gpui_kit::canvas(see, |_, _, _, _| {})
            .absolute()
            .top_0()
            .left_0()
            .size_full()
    }

    /// Send, Stop, or both beside each other: while the agent works, with something in the box.
    pub(super) fn send_and_stop(
        &self,
        thread_id: &ThreadId,
        composer: &Entity<TextareaState>,
        asks_in_words: bool,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (is_busy, can_stop) = (self.is_busy(thread_id, cx), self.can_stop(thread_id, cx));
        let send = (!can_stop || self.holds_a_message(thread_id, cx)).then(|| {
            let (id, composer) = (thread_id.clone(), composer.clone());
            let says = if asks_in_words {
                "Answer (return)"
            } else if !is_busy {
                "Send"
            } else if self.return_steers(thread_id, cx) {
                "Steer (return)"
            } else {
                "Queue (return)"
            };
            round_button(
                "send",
                Icon::new(IconName::ArrowUp).size(px(17.)),
                p,
                cx.listener(move |this, _, window, cx| {
                    this.submit(&id, &composer, window, cx, Way::Return);
                }),
            )
            .debug_selector(|| "send".into())
            .aria_label(says)
            .tooltip(move |window, cx| Tooltip::new(says).build(window, cx))
        });
        let stop = can_stop.then(|| {
            let id = thread_id.clone();
            let square = div().size(px(9.)).rounded(px(2.)).bg(p.foreground);
            round_button(
                "stop",
                square,
                p,
                cx.listener(move |this, _, window, cx| this.stop(&id, window, cx)),
            )
            .bg(p.background)
            .border_2()
            .border_color(p.red)
            .debug_selector(|| "stop".into())
            .aria_label("Stop")
            .tooltip(move |window, cx| {
                // Escape is for an answer.
                let says = if is_busy { "Stop (esc)" } else { "Stop" };
                Tooltip::new(says).build(window, cx)
            })
        });
        h_flex()
            .flex_none()
            .gap(px(6.))
            .children(send)
            .children(stop)
            .into_any_element()
    }

    /// What Return does with a message while the agent works.
    fn return_steers(&self, thread_id: &ThreadId, cx: &gpui_kit::App) -> bool {
        self.ways(thread_id, cx).is_some_and(|ways| ways.steers())
    }
}

/// A sheet with a folded corner and two lines, as the Mac app's pen draws it.
const FILES: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 26 26" fill="none" stroke="black" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M6.4 4.2C9 3.9 12.300 4.100 15.800 4L20 8.300C20.200 13 19.900 17.500 20 21.900C15.400 22.200 10.900 21.900 6.200 22.100C6 16.200 6.300 10.200 6.400 4.200Z"/><path d="M15.700 4.100C15.900 5.500 15.700 7 15.800 8.400C17.200 8.300 18.600 8.500 19.900 8.300"/><path d="M9.300 12.900C11.700 12.700 14.200 13 16.700 12.800"/><path d="M9.200 16.900C11 16.700 12.900 17 14.600 16.800"/></svg>"#;
/// A picture: a frame, a sun and hills.
const PHOTOS: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 26 26" fill="none" stroke="black" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M4 6.100C10 5.800 16 6.200 22.100 6C21.900 10.800 22.200 15.700 22 20.300C16 20.500 10 20.200 3.900 20.400C4.100 15.700 3.800 10.800 4 6.100Z"/><path d="M9.300 9C10.500 8.900 11.200 9.800 11.100 10.800C11 11.900 10 12.500 9 12.300C8 12.100 7.400 11.200 7.700 10.200C7.900 9.500 8.500 9.100 9.300 9Z"/><path d="M4.300 18.800C6.500 16.900 8 15.600 9.700 14.800C11.200 15.700 12.100 16.600 13.200 17.500C14.700 15.500 16 13.700 17.300 12.400C19 13.800 20.400 15.500 21.700 17.200"/></svg>"#;

#[cfg(test)]
mod tests {
    use super::*;
    use aere_box::Agent;

    #[test]
    fn a_row_says_when_the_message_goes() {
        let ways = |agent| Some(Style::of(agent, false));
        assert_eq!(tag(ways(Agent::Claude), true), "Queued");
        assert_eq!(tag(ways(Agent::Codex), false), "After this turn");
        assert_eq!(tag(None, true), "Queued");
    }

    #[test]
    fn a_row_is_one_line_with_what_goes_along() {
        let message = |text: &str, files: usize| -> QueuedMessage {
            let file = serde_json::json!({"name": "a.txt", "path": "/a.txt", "mime": "text/plain", "bytes": 1});
            serde_json::from_value(serde_json::json!({
                "id": 1, "queued_at_ms": 0, "text": text, "attachments": vec![file; files],
            }))
            .unwrap()
        };
        assert_eq!(line(&message("fix\nthe login", 0)), "fix the login");
        assert_eq!(line(&message("see", 1)), "see  · 1 file");
        assert_eq!(line(&message("see", 2)), "see  · 2 files");
    }
}
