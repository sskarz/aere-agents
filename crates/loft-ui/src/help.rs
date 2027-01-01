// Changed for Aere Agents: new here.
//! Help: Report a Bug, Tips and Learn Aere, as plain dialogs from the Help
//! menu and the command bar. Nothing here talks to the network by itself.

use crate::buttons;
use crate::reader::Says as _;
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext as _, ClipboardItem, Context, ElementId, FontWeight,
    InteractiveElement as _, IntoElement, ParentElement as _, Render,
    StatefulInteractiveElement as _, Styled as _, Window, div, prelude::FluentBuilder as _, px,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Topic {
    ReportBug,
    Tips,
    Learn,
}

impl Topic {
    pub fn title(self) -> &'static str {
        match self {
            Topic::ReportBug => "Report a Bug",
            Topic::Tips => "Tips",
            Topic::Learn => "Learn Aere",
        }
    }

    fn icon(self) -> IconName {
        match self {
            Topic::ReportBug => IconName::Bug,
            Topic::Tips => IconName::Sparkles,
            Topic::Learn => IconName::BookOpen,
        }
    }
}

const TIPS: [(&str, &str); 6] = [
    ("Every command", "command_center"),
    ("New chat", "new_chat"),
    ("Search chats", "search"),
    ("New project", "add_project"),
    ("Close what is open", "close"),
    ("Settings", "settings"),
];

const LEARN: [(&str, &str, Option<&str>); 9] = [
    (
        "Chat with an agent",
        "Ask in the box. Each chat keeps its own agent.",
        None,
    ),
    (
        "Start a project",
        "Give it a folder. Its coordinator and threads work beside it.",
        None,
    ),
    (
        "Command bar",
        "Every action, searchable.",
        Some("command_center"),
    ),
    ("New chat", "", Some("new_chat")),
    ("New project", "", Some("add_project")),
    ("Search chats", "", Some("search")),
    ("Settings", "", Some("settings")),
    ("Close what is open", "", Some("close")),
    ("Find in a chat", "", Some("find")),
];

/// Plain facts for a bug report: the app, its version and this system.
pub(crate) fn diagnostics() -> String {
    format!(
        "{} {}\n{} {}",
        crate::brand::NAME,
        crate::brand::VERSION,
        std::env::consts::OS,
        std::env::consts::ARCH
    )
}

pub fn open(topic: Topic, window: &mut Window, cx: &mut App) {
    let view = cx.new(|_| HelpView {
        topic,
        copied: false,
    });
    window.open_dialog(cx, move |dialog, window, _| {
        let narrow = crate::theme::is_narrow(window);
        dialog
            .w(crate::theme::dialog_width(window, 520.))
            .p_0()
            .overflow_hidden()
            .margin_top(px(if narrow { 24. } else { 72. }))
            .close_button(false)
            .child(view.clone())
    });
}

struct HelpView {
    topic: Topic,
    copied: bool,
}

impl HelpView {
    fn tip_row(
        &self,
        id: impl Into<ElementId>,
        label: &str,
        keys: String,
        p: &Palette,
    ) -> AnyElement {
        let says = match keys.is_empty() {
            true => label.to_owned(),
            false => format!("{label}, {keys}"),
        };
        h_flex()
            .id(id)
            .w_full()
            .min_h(px(34.))
            .gap(px(12.))
            .items_center()
            .reads(says)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .child(label.to_owned()),
            )
            .when(!keys.is_empty(), |d| d.child(key_pill(keys, p)))
            .into_any_element()
    }

    fn body(&mut self, cx: &mut Context<Self>, p: &Palette) -> AnyElement {
        match self.topic {
            Topic::ReportBug => {
                let details = diagnostics();
                let copy = buttons::flat("help-copy-details", cx)
                    .label(if self.copied {
                        "Copied"
                    } else {
                        "Copy Details"
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(diagnostics()));
                        this.copied = true;
                        cx.notify();
                    }));
                let issues = buttons::flat("help-open-issues", cx)
                    .label("Open Issues")
                    .on_click(|_, _, cx| {
                        crate::file_links::open_outside(
                            "https://github.com/sskarz/aere-agents/issues",
                            cx,
                        );
                    });
                v_flex()
                    .gap(px(10.))
                    .child(crate::reader::text("Something not working?"))
                    .child(
                        div()
                            .id("help-details")
                            .reads(details.clone())
                            .p_2()
                            .rounded(px(8.))
                            .border_1()
                            .border_color(p.border)
                            .bg(p.elevated)
                            .text_xs()
                            .font_family(p.mono.clone())
                            .child(details),
                    )
                    .child(h_flex().gap_2().items_center().child(copy).child(issues))
                    .into_any_element()
            }
            Topic::Tips => v_flex()
                .gap(px(2.))
                .children(TIPS.into_iter().enumerate().map(|(ix, (label, id))| {
                    let keys = crate::keymap::hint(id, cx);
                    self.tip_row(("help-tip", ix), label, keys, p)
                }))
                .into_any_element(),
            Topic::Learn => v_flex()
                .gap(px(4.))
                .children(
                    LEARN
                        .into_iter()
                        .enumerate()
                        .map(|(ix, (label, line, id))| {
                            let keys = id.map(|id| crate::keymap::hint(id, cx)).unwrap_or_default();
                            let says = match (line.is_empty(), keys.is_empty()) {
                                (true, true) => label.to_owned(),
                                (true, false) => format!("{label}, {keys}"),
                                (false, true) => format!("{label}. {line}"),
                                (false, false) => format!("{label}. {line} {keys}"),
                            };
                            v_flex()
                                .id(("help-learn", ix))
                                .w_full()
                                .gap(px(1.))
                                .py(px(4.))
                                .reads(says)
                                .child(
                                    h_flex()
                                        .w_full()
                                        .gap(px(10.))
                                        .items_center()
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .text_sm()
                                                .font_weight(FontWeight::MEDIUM)
                                                .child(label.to_owned()),
                                        )
                                        .when(!keys.is_empty(), |d| d.child(key_pill(keys, p))),
                                )
                                .when(!line.is_empty(), |d| {
                                    d.child(
                                        div()
                                            .text_xs()
                                            .text_color(p.muted_foreground)
                                            .child(line.to_owned()),
                                    )
                                })
                                .into_any_element()
                        }),
                )
                .into_any_element(),
        }
    }
}

fn key_pill(keys: String, p: &Palette) -> AnyElement {
    div()
        .flex_none()
        .px(px(6.))
        .py(px(2.))
        .rounded(px(5.))
        .border_1()
        .border_color(p.border)
        .bg(p.elevated)
        .text_xs()
        .text_color(p.muted_foreground)
        .child(keys)
        .into_any_element()
}

impl Render for HelpView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::reader::sees(window);
        let p = Palette::of(cx);
        let topic = self.topic;
        let body = self.body(cx, &p);
        let done = buttons::flat("help-done", cx)
            .label("Done")
            .on_click(|_, window, cx| window.close_dialog(cx));
        v_flex()
            .w_full()
            .p(px(20.))
            .gap(px(14.))
            .bg(p.background)
            .text_color(p.foreground)
            .child(
                h_flex()
                    .w_full()
                    .gap(px(10.))
                    .items_center()
                    .child(
                        div()
                            .size(px(32.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(9.))
                            .bg(p.muted)
                            .child(Icon::new(topic.icon()).small().text_color(p.foreground)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .id("help-title")
                            .heads(topic.title(), 1)
                            .text_lg()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(topic.title()),
                    )
                    .child(
                        buttons::close("help-close")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    ),
            )
            .child(
                div()
                    .id("help-body")
                    .w_full()
                    .max_h(px(380.))
                    .overflow_y_scroll()
                    .child(body),
            )
            .child(h_flex().w_full().justify_end().child(done))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<String> {
        text.split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|word| !word.is_empty())
            .map(str::to_lowercase)
            .collect()
    }

    #[test]
    fn topics_say_only_their_own_plain_titles() {
        assert_eq!(Topic::ReportBug.title(), "Report a Bug");
        assert_eq!(Topic::Tips.title(), "Tips");
        assert_eq!(Topic::Learn.title(), "Learn Aere");
        let all = format!(
            "{} {}",
            TIPS.iter().map(|(l, _)| *l).collect::<Vec<_>>().join(" "),
            LEARN
                .iter()
                .map(|(l, d, _)| format!("{l} {d}"))
                .collect::<Vec<_>>()
                .join(" ")
        );
        for word in words(&all) {
            assert!(!["arc", "zen", "dia"].contains(&word.as_str()), "{word}");
        }
    }

    #[test]
    fn diagnostics_carry_the_version_and_nothing_secret() {
        let said = diagnostics();
        assert!(said.contains(crate::brand::VERSION));
        assert!(said.contains(std::env::consts::OS));
        assert!(!said.contains("sk-"));
        assert!(said.lines().count() <= 2);
    }
}
