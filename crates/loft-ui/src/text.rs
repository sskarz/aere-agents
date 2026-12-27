// Changed for Aere Agents.
//! Every Markdown view starts here. The text can be an agent's, a
//! repository's or another computer's, so by itself a view shows no picture
//! and opens only web and mail links. One that knows better says so with
//! `image_source` and `on_link_click`.
//!
//! `clippy.toml` keeps the rest of the app from making one directly.

use gpui_kit::component::text::{TextView, TextViewState};
use gpui_kit::{ElementId, Entity, SharedString};

#[allow(
    clippy::disallowed_methods,
    reason = "`careful` follows; allowed in a browser"
)]
pub fn markdown(id: impl Into<ElementId>, text: impl Into<SharedString>) -> TextView {
    careful(TextView::markdown(id, text))
}

#[allow(
    clippy::disallowed_methods,
    reason = "`careful` follows; allowed in a browser"
)]
pub fn view(state: &Entity<TextViewState>) -> TextView {
    careful(TextView::new(state))
}

fn careful(view: TextView) -> TextView {
    view.image_source(|_| crate::host::blank_image())
        .on_link_click(|url, _, _, cx| crate::file_links::open_outside(url, cx))
}
