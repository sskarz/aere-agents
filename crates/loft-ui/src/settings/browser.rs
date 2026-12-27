// Changed for Aere Agents.
//! Settings ▸ Browser: what the browser panel searches with, what a new
//! tab opens, whether agents' input there is human-like, and which browser
//! shows pages in the web client.

use super::{Field, SettingsView, web::heading};
use crate::browser_setup::{install_button, progress, set_up_button};
use crate::theme::Palette;
use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Sizable as _, v_flex};
use gpui_kit::{AnyElement, Context, Div, IntoElement as _, ParentElement as _, Styled as _, div};
use loft_config::{SEARCH_ENGINES, SettingValue};
use loft_protocol::{BrowserAppAction, BrowserCopy, BrowserSetup};

#[derive(Default)]
pub(super) struct BrowserPage {
    /// "Custom" was picked and no address has been saved for it yet.
    custom: bool,
    /// The daemon was asked about its browser since the page came up.
    pub(super) asked: bool,
}

impl SettingsView {
    /// Search with the engine named `id`, or (`None`) with an address of
    /// the user's own, typed in the field that then shows.
    fn pick_search_engine(&mut self, id: Option<&'static str>, cx: &mut Context<Self>) {
        match id {
            Some(id) => {
                self.browser.custom = false;
                // The first engine is what "nothing set" means.
                let value = if id == SEARCH_ENGINES[0].id {
                    SettingValue::Unset
                } else {
                    SettingValue::Str(id.to_owned())
                };
                self.write(&["browser", "search"], value, false, cx);
            }
            None => {
                self.browser.custom = true;
                cx.notify();
            }
        }
    }

    pub(super) fn browser_page(&mut self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let engine = self.config.browser.search_engine();
        // An address of one's own is in use, or was just asked for.
        let custom = self.browser.custom || engine.is_none();
        let label = match engine {
            Some(engine) if !custom => engine.name,
            _ => "Custom",
        };
        let view = cx.entity();
        let picker = Button::new("browser-search-engine")
            .cursor_pointer()
            .outline()
            .small()
            .label(label)
            .dropdown_menu(move |mut menu, _, _| {
                for option in SEARCH_ENGINES {
                    let view = view.clone();
                    let checked = !custom && engine.is_some_and(|e| e.id == option.id);
                    menu = menu.item(PopupMenuItem::new(option.name).checked(checked).on_click(
                        move |_, _, cx| {
                            view.update(cx, |this, cx| {
                                this.pick_search_engine(Some(option.id), cx)
                            });
                        },
                    ));
                }
                let view = view.clone();
                menu.separator()
                    .item(PopupMenuItem::new("Custom…").checked(custom).on_click(
                        move |_, _, cx| {
                            view.update(cx, |this, cx| this.pick_search_engine(None, cx));
                        },
                    ))
            })
            .into_any_element();

        let mut page = v_flex().child(self.setting_row(
            "Search engine",
            "Used when you type words in the address bar instead of an address.",
            picker,
            p,
        ));
        if custom {
            page = page.child(self.setting_row(
                "Search address",
                "The address to search with. Put %s where your words go.",
                self.text_field(Field::BrowserSearch),
                p,
            ));
        }
        page = page.child(self.setting_row(
            "Home page",
            "Opens in each new browser tab. Leave it empty for a blank tab.",
            self.text_field(Field::BrowserHome),
            p,
        ));
        page = page
            .child(heading(
                "Agents",
                "Agents use the thread's browser tab with the mouse and keyboard, as you would.",
                p,
            ))
            .child(self.toggle_row(
                "Human-like input",
                "The pointer moves along curved paths, typing and scrolling are paced like a person's. A little slower, and sites are less likely to take the agent for a bot.",
                Switch::new("browser-human-input")
                    .cursor_pointer()
                    .checked(self.config.browser.human_input())
                    .on_click(cx.listener(|this, on: &bool, _, cx| {
                        // On is the default.
                        let value = if *on {
                            SettingValue::Unset
                        } else {
                            SettingValue::Bool(false)
                        };
                        this.write(&["browser", "human_input"], value, true, cx);
                    }))
                    .into_any_element(),
                p,
            ));
        // Which program runs on the daemon's computer is for that computer
        // to decide, not for a browser signed in to it.
        if !crate::host::IS_WEB {
            page = self.browser_rows(page, p, cx);
        }
        page.into_any_element()
    }

    /// Which browser shows the pages, setting one up, and the one that was.
    fn browser_rows(&mut self, page: Div, p: &Palette, cx: &mut Context<Self>) -> Div {
        if !std::mem::replace(&mut self.browser.asked, true) {
            self.store
                .update(cx, |s, cx| s.browser_app(BrowserAppAction::Status, cx));
        }
        let known = self.store.read(cx).browser_setup.app.clone();
        let asked = known.is_some();
        let app = known.unwrap_or_default();
        let (hint, control) = if !asked {
            // The answer is a moment away.
            (String::new(), div().into_any_element())
        } else if app.setup.is_busy() {
            let bar = progress("browser-settings-cancel", &app.setup, &self.store, p);
            ("Setting up a browser".to_owned(), bar)
        } else if let Some(program) = &app.program {
            match app.copy.as_ref().filter(|copy| copy.used) {
                Some(copy) => (name_of(copy), self.remove_button()),
                None => {
                    let program = std::path::Path::new(program);
                    let hint = crate::workspace::tilde_path(program);
                    (hint, div().into_any_element())
                }
            }
        } else if let Some(problem) = app.problem {
            (problem, div().into_any_element())
        } else if app.refused.is_some() {
            let button = install_button("browser-settings-install").outline();
            (
                "Install Google Chrome to see pages here".into(),
                button.into_any_element(),
            )
        } else {
            let hint = match app.setup {
                BrowserSetup::Failed { reason } => reason,
                _ => "None yet. Downloads Google's Chrome, about 200 MB.".into(),
            };
            let button =
                set_up_button("browser-settings-set-up", "Set up browser", &self.store).outline();
            (hint, button.into_any_element())
        };
        let mut page = page
            .child(heading(
                "Browser app",
                "Shows the pages of the Browser tab and of agents.",
                p,
            ))
            .child(self.setting_row("In use", &hint, control, p));
        match app.copy {
            Some(copy) if copy.used => {
                page = page.child(
                    self.toggle_row(
                        "Keep it updated",
                        "Once a day, while it is used.",
                        Switch::new("browser-keep-updated")
                            .cursor_pointer()
                            .checked(self.config.browser.keep_updated())
                            .on_click(cx.listener(|this, on: &bool, _, cx| {
                                // On is the default.
                                let value = if *on {
                                    SettingValue::Unset
                                } else {
                                    SettingValue::Bool(false)
                                };
                                this.write(&["browser", "keep_updated"], value, true, cx);
                            }))
                            .into_any_element(),
                        p,
                    ),
                );
            }
            // Another one was installed since, or named below.
            Some(copy) => {
                let row = self.setting_row("Not in use", &name_of(&copy), self.remove_button(), p);
                page = page.child(row);
            }
            None => {}
        }
        page.child(self.setting_row(
            "Use another one",
            "The path of the browser to run. Leave it empty to use Chrome, Chromium, Edge or Brave, whichever is installed.",
            self.text_field(Field::BrowserApp),
            p,
        ))
    }
    /// Deletes the one that was set up.
    fn remove_button(&self) -> AnyElement {
        let store = self.store.clone();
        Button::new("browser-remove")
            .cursor_pointer()
            .outline()
            .small()
            .label("Remove")
            .on_click(move |_, _, cx| {
                store.update(cx, |s, cx| s.browser_app(BrowserAppAction::Remove, cx));
            })
            .into_any_element()
    }
}

fn name_of(copy: &BrowserCopy) -> String {
    format!("Chrome {}, from {}", copy.version, copy.from)
}
