// Changed for Aere Agents: new here.
//! What stands before the name of a thing that an agent has. How it is said: `loft_protocol::agent_rows`.

use crate::project::given::drawing;
use crate::project::plugin_pictures;
use crate::store::AppStore;
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::{App, Div, Entity};
use loft_protocol::agent_rows::Picture;

pub(super) fn draw(
    picture: &Picture,
    store: &Entity<AppStore>,
    name: &str,
    side: f32,
    p: &Palette,
    cx: &mut App,
) -> Div {
    let icon = match picture {
        Picture::Logo(logo) => {
            return plugin_pictures::picture((store, None), name, logo.as_deref(), side, p, cx);
        }
        Picture::Plug => IconName::Plug,
        Picture::Skill => IconName::BookOpen,
        Picture::Command => IconName::Terminal,
        Picture::Helper => IconName::Bot,
        Picture::Instructions => IconName::FileText,
    };
    drawing(icon, side, p)
}
