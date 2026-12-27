// Changed for Aere Agents.
//! Settings ▸ Threads: how a new thread gets its title (`[titles]`): the
//! agent's own, the message's first line until there is one, or, turned on
//! here, one an agent is asked for. And when archived threads
//! are deleted for good (`[threads] delete_archived_after_days`), and
//! whether threads a usage limit stopped carry on at its reset
//! (`[threads] resume_at_reset`). And whether the empty composer offers
//! the agent's guess at the next message (`[threads] suggest_next`). And what
//! happens when an agent is nearly out of its plan (`[threads] when_low`).

use super::{Field, SettingsView, agents::AGENTS, web::heading};
use crate::theme::Palette;
use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Sizable as _, v_flex};
use gpui_kit::{AnyElement, Context, IntoElement as _, ParentElement as _, Styled as _};
use loft_config::SettingValue;
use loft_protocol::HarnessId;

/// `titles.agent` for "the thread's own agent".
const SAME_AGENT: &str = "thread";

/// Agents whose CLI supports the one-off requests used for titles.
fn title_agents() -> impl Iterator<Item = (&'static str, &'static str)> {
    AGENTS.into_iter().filter(|(id, _)| {
        matches!(
            *id,
            HarnessId::CLAUDE | HarnessId::CODEX | HarnessId::OPENCODE
        )
    })
}

/// Picks for deleting archived threads: days (0 = never) and their label.
const ARCHIVE_PRESETS: [(u32, &str); 4] = [
    (0, "Never"),
    (1, "After a day"),
    (7, "After a week"),
    (30, "After a month"),
];

fn archive_label(days: u32) -> String {
    match ARCHIVE_PRESETS.iter().find(|(d, _)| *d == days) {
        Some((_, label)) => (*label).to_owned(),
        None => format!("After {days} days"),
    }
}

const ASK_ME: &str = "Ask me";

/// What `[threads] when_low` can be, each with its words. `now` is among them
/// also when that agent isn't there any more.
fn when_low_options(agents: &[(String, String)], now: &str) -> Vec<(String, String)> {
    let mut options = vec![
        ("ask".to_owned(), ASK_ME.to_owned()),
        (
            "most_left".to_owned(),
            "Switch to the one with most left".to_owned(),
        ),
    ];
    options
        .extend((agents.iter()).map(|(id, name)| (id.clone(), format!("Always switch to {name}"))));
    if !now.is_empty() && !options.iter().any(|(value, _)| value == now) {
        let name = crate::workspace::harness_name(&HarnessId(now.to_owned()));
        options.push((now.to_owned(), format!("Always switch to {name}")));
    }
    options
}

/// Said once it isn't "Ask me": the chat goes to another maker.
fn when_low_hint(now: &str) -> &'static str {
    match now {
        "" | "ask" => "",
        "most_left" | HarnessId::CLAUDE | HarnessId::CODEX => "The next one reads the chat.",
        // They don't keep to a mode as those two do (`low_usage::keeps_to`).
        _ => "The next one reads the chat. Asks first, unless the chat has full access.",
    }
}

impl SettingsView {
    pub(super) fn threads_page(&mut self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let titles = &self.config.titles;
        let generate = titles.generate;
        let current = titles.agent.trim().to_owned();
        let label = title_agents()
            .find(|(id, _)| *id == current)
            .map(|(_, name)| name)
            .unwrap_or("Same as the thread");
        let view = cx.entity();
        let picker = Button::new("titles-agent")
            .cursor_pointer()
            .outline()
            .small()
            .label(label)
            .dropdown_menu(move |mut menu, _, _| {
                let same = !title_agents().any(|(id, _)| id == current);
                let options = std::iter::once((SAME_AGENT, "Same as the thread", same))
                    .chain(title_agents().map(|(id, name)| (id, name, id == current.as_str())));
                for (i, (id, name, checked)) in options.enumerate() {
                    let view = view.clone();
                    if i == 1 {
                        menu = menu.separator();
                    }
                    menu = menu.item(PopupMenuItem::new(name).checked(checked).on_click(
                        move |_, _, cx| {
                            let value = if id == SAME_AGENT {
                                SettingValue::Unset
                            } else {
                                SettingValue::Str(id.to_owned())
                            };
                            view.update(cx, |this, cx| {
                                this.write(&["titles", "agent"], value, true, cx)
                            });
                        },
                    ));
                }
                menu
            })
            .into_any_element();

        let mut page = v_flex().child(self.toggle_row(
            "Generate titles",
            "After your first message, an agent is asked to name the thread in a few words. Off: the agent's own title, or the first line of the message.",
            Switch::new("titles-generate")
                .checked(generate)
                .on_click(cx.listener(|this, on: &bool, _, cx| {
                    // Off is the default.
                    let value = if *on {
                        SettingValue::Bool(true)
                    } else {
                        SettingValue::Unset
                    };
                    this.write(&["titles", "generate"], value, true, cx);
                }))
                .into_any_element(),
            p,
        ));
        if generate {
            page = page
                .child(self.setting_row(
                    "Title agent",
                    "Which agent writes titles. Same as the thread: the agent the thread runs on.",
                    picker,
                    p,
                ))
                .child(self.setting_row(
                    "Title model",
                    "Leave empty for the agent's default.",
                    self.text_field(Field::TitleModel),
                    p,
                ))
                .child(self.setting_row(
                    "Title instructions",
                    "Added to the request, e.g. \"Write titles in English\" or \"Use lowercase\".",
                    self.text_field(Field::TitleInstructions),
                    p,
                ));
        }
        page = page
            .child(heading(
                "Next message",
                "After each turn, the empty composer shows what you will likely send next. Tab puts it in, to send or edit.",
                p,
            ))
            .child(self.toggle_row(
                "Suggest the next message",
                "The thread's agent is asked once after each turn, on the thread's model. It counts toward your plan.",
                Switch::new("threads-suggest-next")
                    .cursor_pointer()
                    .checked(self.config.threads.suggest_next)
                    .on_click(cx.listener(|this, on: &bool, _, cx| {
                        // Off is the default.
                        let value = if *on {
                            SettingValue::Bool(true)
                        } else {
                            SettingValue::Unset
                        };
                        this.write(&["threads", "suggest_next"], value, true, cx);
                    }))
                    .into_any_element(),
                p,
            ))
            .child(heading(
                "Chats outside projects",
                "What you want remembered is kept on this computer, for every agent you chat with.",
                p,
            ))
            .child(self.toggle_row(
                "Remember across chats",
                "Off: a new chat doesn't know what you told an earlier one. What was remembered stays.",
                Switch::new("threads-remember-chats")
                    .cursor_pointer()
                    .checked(self.config.threads.remember_chats)
                    .on_click(cx.listener(|this, on: &bool, _, cx| {
                        // On is the default.
                        let value = if *on {
                            SettingValue::Unset
                        } else {
                            SettingValue::Bool(false)
                        };
                        this.write(&["threads", "remember_chats"], value, true, cx);
                    }))
                    .into_any_element(),
                p,
            ))
            .child(heading(
                "Usage limits",
                "A thread whose agent runs out of its plan's usage stops and says when the limit resets.",
                p,
            ))
            .child(self.when_low_row(p, cx))
            .child(self.toggle_row(
                "Carry on when the limit resets",
                "Limited threads go on by themselves a minute after the reset, then send what was queued. Off: each thread offers it on its own.",
                Switch::new("threads-resume-at-reset")
                    .cursor_pointer()
                    .checked(self.config.threads.resume_at_reset)
                    .on_click(cx.listener(|this, on: &bool, _, cx| {
                        // Off is the default.
                        let value = if *on {
                            SettingValue::Bool(true)
                        } else {
                            SettingValue::Unset
                        };
                        this.write(&["threads", "resume_at_reset"], value, true, cx);
                    }))
                    .into_any_element(),
                p,
            ));
        page = page.child(heading(
            "Archive",
            "Archived threads leave the sidebar and wait under Archived, where you can bring them back.",
            p,
        ));
        page = page.child(self.setting_row(
            "Delete archived threads",
            "Deletes a thread for good this long after it was archived: its conversation, worktree, checkpoints and attachments. Its branch is kept.",
            self.archive_picker(cx),
            p,
        ));
        let days = self.config.threads.delete_archived_after_days;
        let preset = ARCHIVE_PRESETS.iter().any(|(d, _)| *d == days);
        if self.archive_custom || !preset {
            page = page.child(self.setting_row(
                "Days",
                "How many days after archiving, up to 3650. Press Enter to save; empty or 0 is never.",
                self.text_field(Field::ArchiveDays),
                p,
            ));
        }
        page.into_any_element()
    }

    /// Ask when an agent runs low, or have another go on by itself.
    fn when_low_row(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let agents = self.store.read(cx).available_harnesses_all();
        let now = self.config.threads.when_low.trim().to_owned();
        let options = when_low_options(&agents, &now);
        let label = (options.iter())
            .find(|(value, _)| *value == now)
            .map_or(ASK_ME, |(_, label)| label);
        let hint = when_low_hint(&now);
        let label = label.to_owned();
        let view = cx.entity();
        let picker = Button::new("threads-when-low")
            .cursor_pointer()
            .outline()
            .small()
            .label(label.clone())
            .dropdown_menu(move |mut menu, _, _| {
                for (value, name) in options.clone() {
                    let view = view.clone();
                    let checked = name == label;
                    menu = menu.item(PopupMenuItem::new(name).checked(checked).on_click(
                        move |_, _, cx| {
                            let value = match value.as_str() {
                                // It is the default.
                                "ask" => SettingValue::Unset,
                                value => SettingValue::Str(value.to_owned()),
                            };
                            view.update(cx, |this, cx| {
                                this.write(&["threads", "when_low"], value, true, cx)
                            });
                        },
                    ));
                }
                menu
            })
            .into_any_element();
        self.setting_row("When an agent runs low", hint, picker, p)
    }

    fn archive_picker(&self, cx: &mut Context<Self>) -> AnyElement {
        let days = self.config.threads.delete_archived_after_days;
        let custom = self.archive_custom || !ARCHIVE_PRESETS.iter().any(|(d, _)| *d == days);
        let label = if custom && days == 0 {
            "Custom".to_owned()
        } else {
            archive_label(days)
        };
        let view = cx.entity();
        Button::new("archive-delete-after")
            .cursor_pointer()
            .outline()
            .small()
            .label(label)
            .dropdown_menu(move |mut menu, _, _| {
                for (preset, name) in ARCHIVE_PRESETS {
                    let view = view.clone();
                    menu = menu.item(
                        PopupMenuItem::new(name)
                            .checked(!custom && preset == days)
                            .on_click(move |_, _, cx| {
                                let value = if preset == 0 {
                                    SettingValue::Unset
                                } else {
                                    SettingValue::Int(i64::from(preset))
                                };
                                view.update(cx, |this, cx| {
                                    this.archive_custom = false;
                                    this.write(
                                        &["threads", "delete_archived_after_days"],
                                        value,
                                        true,
                                        cx,
                                    );
                                });
                            }),
                    );
                }
                let view = view.clone();
                menu.separator()
                    .item(PopupMenuItem::new("Custom…").checked(custom).on_click(
                        move |_, window, cx| {
                            view.update(cx, |this, cx| {
                                this.archive_custom = true;
                                let input = this.input(Field::ArchiveDays);
                                input.update(cx, |s, cx| {
                                    // Coming from a preset: start empty, so
                                    // typing doesn't add to its number.
                                    let text = if custom && days > 0 {
                                        days.to_string()
                                    } else {
                                        String::new()
                                    };
                                    s.set_value(text, window, cx);
                                    s.focus(window, cx);
                                });
                                cx.notify();
                            });
                        },
                    ))
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agent_running_low_has_three_kinds_of_answer() {
        let words = |agents: &[(&str, &str)], now: &str| -> Vec<String> {
            let agents: Vec<_> = (agents.iter())
                .map(|(id, name)| ((*id).to_owned(), (*name).to_owned()))
                .collect();
            (when_low_options(&agents, now).into_iter())
                .map(|(value, words)| format!("{value}: {words}"))
                .collect()
        };
        let first = [
            "ask: Ask me",
            "most_left: Switch to the one with most left",
            "codex: Always switch to Codex",
        ];
        assert_eq!(words(&[("codex", "Codex")], "ask"), first);
        assert_eq!(words(&[("codex", "Codex")], "codex"), first);
        assert_eq!(when_low_hint("ask"), "");
        assert_eq!(when_low_hint("codex"), "The next one reads the chat.");
        assert!(when_low_hint("opencode").contains("Asks first"));
        // Its program is gone: the setting still says so.
        assert_eq!(words(&[], "codex"), first);
    }
}
