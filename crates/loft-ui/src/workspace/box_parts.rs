// Changed for Aere Agents: new here.
//! What stands around the words in the message box: the messages that wait over it, the menu behind its +, and Send beside
//! Stop.

use super::message_box::Way;
use super::{DraggedQueued, WorkspaceView, round_button};
use crate::buttons::{self, Tip as _};
use crate::press::ClaimsPress as _;
use crate::reader::Says as _;
use crate::theme::Palette;
use aere_box::queue::Style;
use gpui_kit::assets::IconName;
use gpui_kit::component::input::TextareaState;
use gpui_kit::component::popover::Popover;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, h_flex, v_flex};
use gpui_kit::{
    AnyElement, AppContext as _, Context, Entity, FontWeight, InteractiveElement as _,
    IntoElement as _, ParentElement as _, SharedString, StatefulInteractiveElement as _,
    Styled as _, Window, div, prelude::FluentBuilder as _, px,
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

/// "fix the login  · 2 files". Strips verified `MessageFrom::Reply` prompt headers so
/// queued replies show only the user's words beside their ink tether.
fn line(message: &QueuedMessage) -> String {
    let (said, threads) = crate::thread_ref::split(&message.text);
    let reply = crate::reply::ReplyRef::from_message_from(message.from.as_ref());
    let body = match &reply {
        Some(reply) => crate::reply::strip_prompt_prefix(&said, reply),
        None => &said,
    };
    let mut line = crate::command_text::line(body, MOST_SHOWN);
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
                    .says(says)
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
            let reply = crate::reply::ReplyRef::from_message_from(message.from.as_ref());
            let tether = reply.as_ref().map(|reply| {
                let tether_id = loft_protocol::ItemId(format!("queued-{id}"));
                let thread = self.store.read(cx).threads.get(thread_id).cloned();
                let target = thread
                    .as_ref()
                    .and_then(|t| t.read(cx).model.as_ref())
                    .and_then(|m| crate::reply::resolve_target(&m.items, &tether_id, reply));
                crate::reply::ink_tether(&tether_id, reply, target, p, move |to, _, cx| {
                    if let Some(thread) = &thread {
                        thread.update(cx, |t, cx| t.jump_to(to, cx));
                    }
                })
            });
            let shown = line(&message);
            let reads = match &reply {
                Some(reply) => format!(
                    "{}: Replying to {} ({}): {shown}",
                    tag(ways, can_steer),
                    reply.speaker,
                    reply.excerpt
                ),
                None => format!("{}: {shown}", tag(ways, can_steer)),
            };
            let drag = DraggedQueued {
                thread_id: thread_id.clone(),
                id,
                text: shown.clone(),
            };
            let thread = thread_id.clone();
            let over = p.hover;
            let bar = h_flex()
                .id(SharedString::from(format!("queued-{ix}")))
                .debug_selector(move || format!("queued-{ix}"))
                .w_full()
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
                        .id("words")
                        .reads(reads)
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
                });
            match tether {
                Some(tether) => v_flex()
                    .w_full()
                    .pt(px(2.))
                    .child(h_flex().w_full().justify_end().child(tether))
                    .child(bar)
                    .into_any_element(),
                None => bar.into_any_element(),
            }
        });
        let rows: Vec<_> = rows.collect();
        Some(
            v_flex()
                .id("queue")
                .holds("Queued messages")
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
                .id("box-note")
                .reads(note.text.clone())
                .debug_selector(|| "box-note".into())
                .px(px(14.))
                .pb(px(6.))
                .text_size(px(12.5))
                .text_color(color)
                .child(note.text)
                .into_any_element(),
        )
    }

    /// The + of the box. `is_new`: nothing was said in the chat yet.
    pub(super) fn add_button(
        &mut self,
        thread_id: &ThreadId,
        is_new: bool,
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let menu = self.add_menu(thread_id, is_new, window, cx);
        let is_open = self.rendering_focused && menu.read(cx).is_open_for(thread_id);
        let trigger = buttons::glyph("attach")
            .size(px(32.))
            .rounded(px(9.))
            .tip("Add files, images or folders")
            .child(
                Icon::new(IconName::Plus)
                    .size(px(18.))
                    .text_color(p.foreground),
            );
        #[cfg(all(test, feature = "test-support"))]
        let trigger = trigger.debug_selector(|| "attach".into());
        let [card, row] = self.box_seen.get();
        // Over the box, whatever is written in it; over a new one stands Cue.
        let (anchor, far) = match is_new {
            true => (gpui_kit::Anchor::TopLeft, card.bottom() - row.bottom()),
            false => (gpui_kit::Anchor::BottomLeft, row.top() - card.top()),
        };
        let focus = gpui_kit::Focusable::focus_handle(menu.read(cx), cx);
        let (id, content) = (thread_id.clone(), menu.clone());
        Popover::new("add-popover")
            .anchor(anchor)
            .offset(far + px(5.))
            .appearance(false)
            .open(is_open)
            .track_focus(&focus)
            .on_open_change(cx.listener(move |this, open: &bool, window, cx| {
                let (id, has_room) = (id.clone(), this.room_for_files(&id) > 0);
                menu.update(cx, |menu, cx| match open {
                    true => menu.opens(id, has_room, false, window, cx),
                    false => menu.closes(cx),
                });
                cx.notify();
            }))
            .trigger(trigger)
            .content(move |_, _, _| content.clone())
            .into_any_element()
    }

    /// Lies in the box and in its row of buttons, and sees where both are.
    pub(super) fn sees_the_box(&self, is_box: bool) -> impl gpui_kit::IntoElement + use<> {
        let seen = self.box_seen.clone();
        let see = move |bounds: gpui_kit::Bounds<gpui_kit::Pixels>, _: &mut _, _: &mut _| {
            let mut both = seen.get();
            both[usize::from(!is_box)] = bounds;
            seen.set(both);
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
            .aria_label(crate::reader::called(says))
            .tooltip(move |window, cx| Tooltip::new(says).build(window, cx))
        });
        let stop = can_stop.then(|| {
            let id = thread_id.clone();
            // Escape is for an answer.
            let says = if is_busy { "Stop (esc)" } else { "Stop" };
            let stops = cx.listener(move |this, _, window, cx| this.stop(&id, window, cx));
            buttons::stop("stop", 34., says, p, stops).debug_selector(|| "stop".into())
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

        // Verified reply provenance strips the prompt header; plain text without it stays literal.
        let raw = "Replying to Antigravity:\n> Cue mockups ready.\n\nYes publish beta";
        let plain_msg = message(raw, 0);
        assert_eq!(
            line(&plain_msg),
            "Replying to Antigravity: > Cue mockups ready. Yes publish beta"
        );
        let reply_msg: QueuedMessage = serde_json::from_value(serde_json::json!({
            "id": 2,
            "queued_at_ms": 0,
            "text": raw,
            "from": {
                "who": "reply",
                "target": "m1",
                "speaker": "Antigravity",
                "excerpt": "Cue mockups ready.",
            },
        }))
        .unwrap();
        assert!(reply_msg.is_persons() && reply_msg.is_the_persons());
        assert_eq!(line(&reply_msg), "Yes publish beta");
    }
}
