// Changed for Aere Agents: new here.
//! The plugins' own pictures, as their marketplaces show them. The engine has them, and gives only those a marketplace or a plugin of the
//! project names; they are anybody's files, so they are drawn where such pictures are (`crate::pictures`), once, as large as a tile.
//!
//! Only what is on the screen is asked for, a few at a time.

use super::given::tile;
use super::went_away;
use crate::store::{AppStore, request_in};
use crate::theme::Palette;
use gpui_kit::{
    Animation, AnimationExt as _, App, AppContext as _, Context, Div, Entity, EntityId, Global,
    Hsla, IntoElement as _, ParentElement as _, RenderImage, SharedString, Styled as _, WeakEntity,
    div, img, prelude::FluentBuilder as _, px, rgb,
};
use loft_protocol::{ErrorBody, ProjectId, Request, Response};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;
use web_time::Instant;

/// Two pixels for each point of the largest it is drawn.
const SIDE: u32 = 104;
/// So many are asked for and drawn at the same time.
const AT_ONCE: usize = 4;
/// Then it begins anew.
const MOST: usize = 400;
/// One that can't be had now is asked for again after this.
const AGAIN: Duration = Duration::from_secs(60);
const COMES_IN: Duration = Duration::from_millis(200);

#[derive(Clone)]
struct Small {
    image: Arc<RenderImage>,
    /// It has a ground of its own, out to its edges. The others stand on white.
    fills_tile: bool,
    since: Instant,
}

enum State {
    OnItsWay,
    Here(Small),
    Missing(Instant),
    /// The engine was away. It is asked when it is back.
    Unasked,
}

pub(crate) struct Pictures {
    store: WeakEntity<AppStore>,
    all: HashMap<String, State>,
    /// Each for a project, or for the agents' own.
    waiting: VecDeque<(Option<ProjectId>, String)>,
    going: usize,
}

/// One for each engine a window is on.
#[derive(Default)]
struct All(HashMap<EntityId, Entity<Pictures>>);

impl Global for All {}

/// Whoever shows some looks at this one, and hears of each that comes.
pub(crate) fn of(store: &Entity<AppStore>, cx: &mut App) -> Entity<Pictures> {
    if let Some(there) = cx.default_global::<All>().0.get(&store.entity_id()) {
        return there.clone();
    }
    let new = cx.new(|_| Pictures {
        store: store.downgrade(),
        all: HashMap::new(),
        waiting: VecDeque::new(),
        going: 0,
    });
    let mut all = std::mem::take(&mut cx.default_global::<All>().0);
    // (Windows that were closed.)
    all.retain(|_, pictures| pictures.read(cx).store.upgrade().is_some());
    all.insert(store.entity_id(), new.clone());
    cx.default_global::<All>().0 = all;
    new
}

impl Pictures {
    fn wants(
        &mut self,
        project: Option<&ProjectId>,
        logo: &str,
        cx: &mut Context<Self>,
    ) -> Option<Small> {
        match self.all.get(logo) {
            Some(State::Here(small)) => return Some(small.clone()),
            Some(State::Missing(since)) if since.elapsed() > AGAIN => {}
            Some(State::Unasked) if !self.is_away(cx) => {}
            Some(_) => return None,
            None => {}
        }
        if self.all.len() >= MOST {
            // (Those that are on their way are waited for.)
            let is_done = |_: &String, state: &mut State| !matches!(state, State::OnItsWay);
            for (_, state) in self.all.extract_if(is_done) {
                if let State::Here(small) = state {
                    cx.defer(move |cx| cx.drop_image(small.image, None));
                }
            }
        }
        self.all.insert(logo.to_owned(), State::OnItsWay);
        self.waiting.push_back((project.cloned(), logo.to_owned()));
        self.goes_on(cx);
        None
    }

    fn lost(&self, err: &ErrorBody, cx: &App) -> bool {
        let store = self.store.upgrade();
        store.is_some_and(|store| went_away(&store, err, cx))
    }

    fn is_away(&self, cx: &App) -> bool {
        let store = self.store.upgrade();
        store.is_none_or(|store| store.read(cx).client().is_none())
    }

    fn goes_on(&mut self, cx: &mut Context<Self>) {
        let Some(store) = self.store.upgrade() else {
            return;
        };
        while self.going < AT_ONCE {
            // (What the person looks at now was asked for last.)
            let Some((project_id, logo)) = self.waiting.pop_back() else {
                return;
            };
            self.going += 1;
            let of = logo.clone();
            let request = match project_id {
                Some(project_id) => Request::PluginIcon {
                    project_id,
                    logo: of,
                },
                None => Request::AgentPluginIcon { logo: of },
            };
            request_in(&store, request, cx, |this, answer, cx| {
                let bytes = match answer {
                    Ok(Response::PluginIcon { data }) => data,
                    Err(err) if this.lost(&err, cx) => {
                        this.is_known(logo, State::Unasked, cx);
                        return;
                    }
                    _ => None,
                };
                let Some(bytes) = bytes else {
                    this.came(logo, None, cx);
                    return;
                };
                let drawn = cx.background_spawn(crate::pictures::for_a_tile(bytes.0, SIDE));
                cx.spawn(async move |this, cx| {
                    let drawn = drawn.await;
                    _ = this.update(cx, |this, cx| {
                        let drawn = drawn.inspect_err(|err| {
                            tracing::debug!("a plugin's picture isn't shown: {err:#}");
                        });
                        this.came(logo, drawn.ok(), cx);
                    });
                })
                .detach();
            });
        }
    }

    fn came(&mut self, logo: String, drawn: Option<image::RgbaImage>, cx: &mut Context<Self>) {
        let state = match drawn {
            Some(picture) => State::Here(Small {
                fills_tile: fills(&picture),
                image: crate::pictures::rendered(vec![image::Frame::new(picture)]),
                since: Instant::now(),
            }),
            None => State::Missing(Instant::now()),
        };
        self.is_known(logo, state, cx);
    }

    fn is_known(&mut self, logo: String, state: State, cx: &mut Context<Self>) {
        self.all.insert(logo, state);
        self.going -= 1;
        self.goes_on(cx);
        cx.notify();
    }
}

/// Whether the middle of each of its edges can be seen.
fn fills(picture: &image::RgbaImage) -> bool {
    let (middle, near, far) = (SIDE / 2, 2, SIDE - 3);
    [(middle, near), (middle, far), (near, middle), (far, middle)]
        .iter()
        .all(|(x, y)| picture.get_pixel(*x, *y)[3] > 240)
}

/// Behind the first letter of a plugin that has no picture: always the same for the same name.
fn tint(name: &str, p: &Palette) -> Hsla {
    const TINTS: [(u32, u32); 5] = [
        (0xF3DED8, 0x4A2F2A),
        (0xDCE4F5, 0x2B3756),
        (0xDDEBDD, 0x2A4232),
        (0xF4E8CC, 0x4A3F24),
        (0xE8DEF0, 0x3E3050),
    ];
    let sum = name.bytes().fold(0u32, |sum, byte| {
        sum.wrapping_mul(31).wrapping_add(byte.into())
    });
    let (light, dark) = TINTS[sum as usize % TINTS.len()];
    rgb(if p.dark { dark } else { light }).into()
}

/// A plugin's picture on a white tile (many are black, and wouldn't be seen on a dark page), or its first letter.
pub(crate) fn picture(
    (store, project): (&Entity<AppStore>, Option<&ProjectId>),
    name: &str,
    logo: Option<&str>,
    side: f32,
    p: &Palette,
    cx: &mut App,
) -> Div {
    let small = logo.and_then(|logo| {
        let pictures = of(store, cx);
        pictures.update(cx, |pictures, cx| pictures.wants(project, logo, cx))
    });
    let Some(small) = small else {
        let first = name.chars().find(|c| c.is_alphanumeric());
        let first = first.map(|c| c.to_uppercase().collect::<String>());
        let letter = crate::ink::title(side * 0.5).child(first.unwrap_or_default());
        return tile(side, p)
            .bg(tint(name, p))
            .text_color(p.foreground)
            .child(letter);
    };
    let inner = match small.fills_tile {
        true => side - 2.,
        false => side * 0.66,
    };
    let is_new = small.since.elapsed() < COMES_IN;
    let drawn = img(small.image).size(px(inner));
    let drawn = match small.fills_tile {
        true => drawn.rounded(px(side * 0.24 - 1.)).bg(gpui_kit::white()),
        false => drawn,
    };
    let drawn = match is_new && !cx.reduce_motion() {
        true => {
            let id = SharedString::from(format!("picture-{}", logo.unwrap_or_default()));
            let comes = Animation::new(COMES_IN);
            let comes = drawn.with_animation(id, comes, |d, along| d.opacity(along));
            comes.into_any_element()
        }
        false => drawn.into_any_element(),
    };
    tile(side, p)
        // (The white would be seen round its corners on a dark page.)
        .when(small.fills_tile, |d| d.bg(gpui_kit::transparent_black()))
        .overflow_hidden()
        .child(div().flex_none().child(drawn))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drawn(svg: &str) -> image::RgbaImage {
        let drawing = crate::pictures::for_a_tile(svg.into(), SIDE);
        futures::executor::block_on(drawing).unwrap()
    }

    #[test]
    fn a_picture_of_any_size_is_as_large_as_its_tile() {
        let of = |width: u32, height: u32, inside: &str| {
            let start = r#"<svg xmlns="http://www.w3.org/2000/svg""#;
            drawn(&format!(
                r#"{start} width="{width}" height="{height}">{inside}</svg>"#
            ))
        };
        let ground = r#"<rect width="100%" height="100%" fill="red"/>"#;
        for side in [8, 24, 3_000] {
            let picture = of(side, side, ground);
            assert_eq!(picture.dimensions(), (SIDE, SIDE));
            assert!(fills(&picture), "{side}");
        }
        // One that is wider than high stands in the middle.
        let wide = of(200, 100, ground);
        assert!(!fills(&wide));
        assert_eq!(wide.get_pixel(SIDE / 2, 2)[3], 0);
        assert_eq!(wide.get_pixel(SIDE / 2, SIDE / 2).0, [255, 0, 0, 255]);

        let mut png = Vec::new();
        let small = image::RgbaImage::from_pixel(10, 5, image::Rgba([0, 0, 255, 255]));
        let encoder = image::codecs::png::PngEncoder::new(&mut png);
        small.write_with_encoder(encoder).unwrap();
        let picture = futures::executor::block_on(crate::pictures::for_a_tile(png, SIDE)).unwrap();
        assert_eq!(picture.get_pixel(SIDE / 2, SIDE / 2).0, [0, 0, 255, 255]);
        assert_eq!(picture.get_pixel(SIDE / 2, 2)[3], 0);
    }

    #[test]
    fn what_shows_nothing_is_no_picture() {
        for bytes in [
            &br#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"/>"#[..],
            b"<svg",
            b"\x89PNG\r\n\x1a\nno",
        ] {
            let drawing = crate::pictures::for_a_tile(bytes.to_vec(), SIDE);
            assert!(futures::executor::block_on(drawing).is_err());
        }
    }
}
