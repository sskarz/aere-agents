// Changed for Aere Agents: new here.
//! What the project's agents made, on top of its threads: a line of cards that goes sideways, the last changed first, and "All" for the whole of
//! it in the list's place. It is one row of the Threads tab's list and goes with it.

use super::artifacts::{corner_mark, ink_shadow, kind_icon, kind_name, title, video_play_badge};
use super::list::ago;
use super::search::{Filter, Query, fold};
use super::thread_row::{PADDING, chevron, marked};
use super::threads::{Target, ThreadsView};
use crate::press::ClaimsPress as _;
use crate::reader::Says as _;
use crate::store::StoreEvent;
use crate::theme::Palette;
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::{Icon, VirtualListScrollHandle, h_virtual_list};
use gpui_kit::{
    AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement, ObjectFit,
    ParentElement as _, Pixels, ScrollStrategy, SharedString, Size,
    StatefulInteractiveElement as _, Styled as _, StyledImage as _, Window, div, img, point,
    prelude::FluentBuilder as _, px, size,
};
use loft_protocol::{ArtifactId, ArtifactInfo, ArtifactKind, ThreadId};
use std::rc::Rc;

/// Where a name is typed over.
const SHELF: &str = "shelf";
const HEADING: f32 = 40.;
pub(super) const CARD: (f32, f32) = (166., 130.);
const PICTURE: f32 = 92.;
const GAP: f32 = 12.;
const ARROW: f32 = 26.;

/// How the person has the shelf, and what is on it.
pub(super) struct Shelf {
    /// In the order they stand.
    pub items: Rc<Vec<ArtifactId>>,
    pub is_folded: bool,
    /// Only what this thread made, and what the thread is called.
    pub made_by: Option<(ThreadId, String)>,
    scroll: VirtualListScrollHandle,
    sizes: Rc<Vec<Size<Pixels>>>,
}

impl Default for Shelf {
    fn default() -> Self {
        Self {
            items: Rc::default(),
            is_folded: false,
            made_by: None,
            scroll: VirtualListScrollHandle::new(),
            sizes: Rc::default(),
        }
    }
}

/// `query` is in an artifact's name, in what it says of itself, or in who made it.
pub(super) fn is_found(artifact: &ArtifactInfo, query: &Query) -> bool {
    query.is_empty() || {
        let ArtifactInfo {
            title,
            summary,
            handle,
            by,
            ..
        } = artifact;
        let kind = kind_name(artifact.kind);
        query.finds(&fold(&format!(
            "{title}\n{summary}\n{handle}\n{kind}\n{by}"
        )))
    }
}

impl Shelf {
    /// A search, and one thread's own, show the cards whatever is folded.
    pub fn shows_cards(&self, query: &Query) -> bool {
        !self.is_folded || !query.is_empty() || self.made_by.is_some()
    }

    pub fn height(&self, query: &Query) -> f32 {
        match self.shows_cards(query) {
            true => HEADING + 2. + CARD.1 + 4.,
            false => HEADING,
        }
    }

    fn heading(&self, query: &Query) -> String {
        let name = match &self.made_by {
            Some((_, name)) if query.is_empty() => format!("Artifacts by {name}"),
            _ => "Artifacts".into(),
        };
        match self.items.len() {
            count if query.is_empty() => format!("{name} · {count}"),
            1 => format!("{name} · 1 match"),
            count => format!("{name} · {count} matches"),
        }
    }

    /// Which of `all` are on it. While the pointer is over it (`is_held`) what is there stays where it is.
    pub fn list(&mut self, all: &[ArtifactInfo], query: &Query, is_held: bool) {
        // The last one it made went: everything again.
        if let Some((thread, _)) = &self.made_by
            && !all.iter().any(|a| a.thread_id == *thread)
        {
            self.made_by = None;
        }
        let maker = self.made_by.as_ref().filter(|_| query.is_empty());
        let mut found: Vec<ArtifactId> = all
            .iter()
            .filter(|a| maker.is_none_or(|(thread, _)| a.thread_id == *thread))
            .filter(|a| is_found(a, query))
            .map(|a| a.id.clone())
            .collect();
        if is_held {
            let before = &self.items;
            let mut held: Vec<ArtifactId> = before.to_vec();
            held.extend(found.into_iter().filter(|id| !before.contains(id)));
            // (At the end nothing has to keep its place.)
            while held
                .last()
                .is_some_and(|id| !all.iter().any(|a| a.id == *id))
            {
                held.pop();
            }
            found = held;
        }
        if *self.items != found {
            // Each has the gap that follows it, and the first the margin before.
            let last = found.len().saturating_sub(1);
            let sizes = (0..found.len()).map(|ix| {
                let before = if ix == 0 { PADDING } else { 0. };
                let after = if ix == last { PADDING } else { GAP };
                size(px(before + CARD.0 + after), px(CARD.1))
            });
            self.sizes = Rc::new(sizes.collect());
            self.items = Rc::new(found);
        }
    }

    pub fn to_the_start(&self) {
        self.scroll.set_offset(point(px(0.), px(0.)));
    }

    pub fn reveal(&self, id: &ArtifactId) {
        if let Some(ix) = self.items.iter().position(|item| item == id) {
            self.scroll.scroll_to_item(ix, ScrollStrategy::Top);
        }
    }
}

/// How far the cards are moved, and may be.
struct Along {
    offset: f32,
    most: f32,
}

impl Along {
    fn of(count: usize, scrolled: f32, width: f32) -> Self {
        let whole = 2. * PADDING + count as f32 * (CARD.0 + GAP) - GAP;
        let most = (whole - width).max(0.);
        Self {
            offset: (-scrolled).clamp(0., most),
            most,
        }
    }

    /// As many whole cards on as fit.
    fn turned(&self, forward: bool, width: f32) -> f32 {
        let step = CARD.0 + GAP;
        let cards = ((width - PADDING) / step).floor().max(1.);
        let by = if forward { cards * step } else { -cards * step };
        (self.offset + by).clamp(0., self.most)
    }
}

impl ThreadsView {
    pub(super) fn shelf_row(
        &mut self,
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let query = &self.look.query;
        let shows_cards = self.shelf.shows_cards(query);
        let words = self.shelf.heading(query);
        let is_filtered = self.shelf.made_by.is_some() && query.is_empty();
        let heading = div().id("shelf-heading");
        #[cfg(all(test, feature = "test-support"))]
        let heading = {
            let words = format!("heading {words}");
            heading.debug_selector(move || words)
        };
        let heading = heading
            .flex_1()
            .min_w_0()
            .h_full()
            .pt(px(11.))
            .pl(px(PADDING))
            .flex()
            .items_start()
            .gap(px(4.))
            .cursor_pointer()
            .unfolds(words.clone(), shows_cards)
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.))
                    .line_height(px(18.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(p.foreground)
                    .child(words),
            )
            .child(
                div()
                    .pt(px(3.5))
                    .child(chevron(!shows_cards, p.muted_foreground)),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                // Shown for a search or a thread anyway: nothing to fold.
                if this.look.query.is_empty() && this.shelf.made_by.is_none() {
                    this.shelf.is_folded = !this.shelf.is_folded;
                    let (project, is_folded) = (this.project.clone(), this.shelf.is_folded);
                    this.store
                        .update(cx, |s, _| s.fold_shelf(project, is_folded));
                    cx.defer(crate::windows::save_session);
                    this.list_again(false, cx);
                }
            }));
        let all = div().id("shelf-all");
        let words = if is_filtered { "Show all" } else { "All" };
        #[cfg(all(test, feature = "test-support"))]
        let all = all.debug_selector(move || format!("shelf {words}"));
        let all = all
            .flex_none()
            .h(px(22.))
            .mr(px(PADDING - 6.))
            .px(px(6.))
            .flex()
            .items_center()
            .text_size(px(12.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(p.muted_foreground)
            .cursor_pointer()
            .hover(|d| d.text_color(p.foreground))
            .says(match is_filtered {
                true => "Show all artifacts",
                false => "All artifacts",
            })
            .child(words)
            .on_click(cx.listener(move |this, _, _, cx| {
                if is_filtered {
                    this.shelf.made_by = None;
                    this.shelf.to_the_start();
                    this.list_again(false, cx);
                } else {
                    this.show_grid(true, cx);
                }
            }));
        let top = div()
            .h(px(HEADING))
            .w_full()
            .flex()
            .items_center()
            .child(heading)
            .child(all);
        let shelf = div().relative().size_full().child(top);
        if !shows_cards {
            return shelf.into_any_element();
        }
        let width = self.width.get();
        let along = Along::of(
            self.shelf.items.len(),
            f32::from(self.shelf.scroll.offset().x),
            width,
        );
        let cards = h_virtual_list(
            cx.entity(),
            "shelf-cards",
            self.shelf.sizes.clone(),
            |this, range, window, cx| {
                let p = Palette::of(cx);
                let items = this.shelf.items.clone();
                range
                    .filter_map(|ix| Some((ix, items.get(ix)?)))
                    .map(|(ix, id)| {
                        let card = this.card(id, &p, window, cx);
                        div()
                            .size_full()
                            .when(ix == 0, |d| d.pl(px(PADDING)))
                            .children(card)
                    })
                    .collect::<Vec<_>>()
            },
        )
        .track_scroll(&self.shelf.scroll);
        let arrow = |forward: bool, cx: &mut Context<Self>| {
            let (id, says) = match forward {
                true => ("shelf-more", "More artifacts"),
                false => ("shelf-earlier", "Earlier artifacts"),
            };
            let arrow = div().id(id);
            #[cfg(all(test, feature = "test-support"))]
            let arrow = arrow.debug_selector(move || says.into());
            let piece = &aere_ink::FOLDED;
            arrow
                .absolute()
                .top(px(HEADING + 2. + (PICTURE - ARROW) / 2.))
                .map(|d| match forward {
                    true => d.right(px(5.)),
                    false => d.left(px(5.)),
                })
                .size(px(ARROW))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(8.))
                .bg(p.background)
                .border(px(1.2))
                .border_color(p.foreground)
                .shadow(ink_shadow(2., p))
                .cursor_pointer()
                .occlude()
                .says(says)
                .child(match forward {
                    true => crate::ink::mark(piece, p.foreground),
                    false => crate::ink::turned(piece, p.foreground),
                })
                .tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(says).build(window, cx)
                })
                .claims_press()
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    let scroll = &this.shelf.scroll;
                    let width = this.width.get();
                    let at = f32::from(scroll.offset().x);
                    let along = Along::of(this.shelf.items.len(), at, width);
                    scroll.set_offset(point(px(-along.turned(forward, width)), px(0.)));
                    cx.notify();
                }))
        };
        let _ = window;
        shelf
            .child(
                div()
                    .absolute()
                    .top(px(HEADING + 2.))
                    .left_0()
                    .w_full()
                    .h(px(CARD.1))
                    // The arrows come and go with where it is.
                    .on_scroll(cx.listener(|_, _, _, cx| cx.notify()))
                    .child(cards.size_full()),
            )
            .when(along.offset >= 1., |d| d.child(arrow(false, cx)))
            .when(along.offset < along.most - 1., |d| d.child(arrow(true, cx)))
            .into_any_element()
    }

    fn card(
        &mut self,
        id: &ArtifactId,
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.made.update(cx, |made, cx| made.want_picture(id, cx));
        let made = self.made.read(cx);
        let artifact = made.all().iter().find(|a| a.id == *id)?;
        #[cfg(all(test, feature = "test-support"))]
        crate::items::built::one(&ThreadId(artifact.id.0.clone()), "shelf card");
        let picture = made.picture(id);
        let update = made.was_updated(id);
        let is_new = self.store.read(cx).unread.contains(&artifact.thread_id);
        let name = title(artifact);
        let words = format!(
            "{name}\n{} · {} · v{} · by {}",
            artifact.handle,
            kind_name(artifact.kind),
            artifact.version,
            crate::command_text::words_on_a_line(&artifact.by, 40),
        );
        let items = super::made::menu(&artifact.id, Some(SHELF.into()), name.clone(), &self.store);
        let names = self.store.read(cx).made.as_ref();
        let field = names.and_then(|names| names.read(cx).name_field(id, SHELF));
        let badge = |words: String, bg| {
            let badge = corner_mark(words.clone(), bg, p.background, true);
            #[cfg(all(test, feature = "test-support"))]
            let badge = {
                let says = format!("{words} on {name}");
                badge.debug_selector(move || says.clone())
            };
            badge
        };
        let badge = match update {
            Some(version) => Some(badge(format!("✓ v{version}"), p.red)),
            None => is_new.then(|| badge("New".into(), p.foreground)),
        };
        let card = div().id(SharedString::from(format!("shelf-{id}")));
        #[cfg(all(test, feature = "test-support"))]
        let card = {
            let name = name.clone();
            card.debug_selector(move || format!("shelf artifact {name}"))
        };
        let artifact_id = id.clone();
        let card = card
            .relative()
            .w(px(CARD.0))
            .h(px(CARD.1))
            .flex_none()
            .rounded(px(10.))
            .border(px(1.4))
            .border_color(p.foreground)
            .bg(p.background)
            .shadow(ink_shadow(2.5, p))
            .hover(|d| d.shadow(ink_shadow(3.5, p)))
            .overflow_hidden()
            .cursor_pointer()
            .child(
                div()
                    .relative()
                    .h(px(PICTURE))
                    .w_full()
                    .border_b(px(1.4))
                    .border_color(p.foreground)
                    .bg(p.muted)
                    .text_color(p.muted_foreground)
                    .flex()
                    .items_center()
                    .justify_center()
                    .overflow_hidden()
                    .rounded_t(px(9.))
                    .map(|d| match picture {
                        Some(picture) => d
                            .child(img(picture).size_full().object_fit(ObjectFit::Cover))
                            .when(artifact.kind == ArtifactKind::Video, |d| {
                                d.child(video_play_badge(30.))
                            }),
                        None if artifact.kind == ArtifactKind::Video => {
                            d.child(video_play_badge(30.))
                        }
                        None => d.child(Icon::new(kind_icon(artifact.kind)).size(px(28.))),
                    }),
            )
            .child(
                div()
                    .px(px(10.))
                    .pt(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_size(px(13.))
                    .line_height(px(17.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::BOLD)
                            .text_color(p.foreground)
                            .child(match field {
                                Some(field) => field.into_any_element(),
                                None => marked(&name, &self.look.query, p).into_any_element(),
                            }),
                    )
                    .child(
                        div()
                            .flex_none()
                            .font_family(p.mono.clone())
                            .text_size(px(10.5))
                            .text_color(p.muted_foreground)
                            .child(ago(artifact.updated_at_ms, chrono::Local::now())),
                    ),
            )
            .children(badge)
            .children(self.focus_mark(&Target::Artifact(id.clone()), p, window))
            .says(name.clone())
            .tooltip(super::thread_row::tip(words))
            .on_click(cx.listener(move |this, _, _, cx| {
                let artifact_id = artifact_id.clone();
                (this.store).update(cx, |_, cx| {
                    cx.emit(StoreEvent::OpenArtifact { artifact_id })
                });
            }))
            .context_menu(items);
        Some(card.into_any_element())
    }

    /// "2 artifacts" under a thread: the shelf has only those.
    pub(super) fn show_made_by(
        &mut self,
        thread: ThreadId,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.shelf.made_by = Some((thread, name));
        self.shelf.to_the_start();
        // A list that is narrowed has no shelf, and their names need not match what was looked for.
        self.look.filter = Filter::Everything;
        self.clear_search(window, cx);
        self.to_the_top();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn artifact(id: &str, thread: &str, title: &str) -> ArtifactInfo {
        serde_json::from_value(json!({
            "id": format!("0c1d2e3f-0000-4000-8000-00000000000{id}"), "project_id": "p", "thread_id": thread, "handle": format!("a{id}"),
            "title": title, "kind": "page", "by": "t1", "version": 1, "created_at_ms": 0, "updated_at_ms": 0,
        }))
        .unwrap()
    }

    fn handles(shelf: &Shelf) -> Vec<String> {
        let last = |id: &ArtifactId| id.0.chars().last().unwrap().to_string();
        shelf.items.iter().map(last).collect()
    }

    #[test]
    fn a_threads_own_artifacts_stand_alone_until_the_last_is_gone() {
        let all = [
            artifact("1", "x", "Plan"),
            artifact("2", "y", "Chart"),
            artifact("3", "x", "Notes"),
        ];
        let none = Query::default();
        let mut shelf = Shelf::default();
        shelf.list(&all, &none, false);
        assert_eq!(shelf.heading(&none), "Artifacts · 3");
        shelf.is_folded = true;
        assert_eq!(shelf.height(&none), 40.);
        shelf.made_by = Some((ThreadId("x".into()), "t3".into()));
        shelf.list(&all, &none, false);
        assert_eq!(handles(&shelf), ["1", "3"]);
        assert_eq!(shelf.heading(&none), "Artifacts by t3 · 2");
        assert_eq!(shelf.height(&none), 176.);
        // A search looks through all of them.
        let chart = Query::new("chart");
        shelf.list(&all, &chart, false);
        assert_eq!(handles(&shelf), ["2"]);
        assert_eq!(shelf.heading(&chart), "Artifacts · 1 match");
        shelf.list(&all[1..2], &none, false);
        assert_eq!(handles(&shelf), ["2"]);
        assert!(shelf.made_by.is_none());
    }

    #[test]
    fn a_card_stays_under_the_pointer() {
        let [a, b, c] = ["1", "2", "3"].map(|id| artifact(id, "x", "Plan"));
        let none = Query::default();
        let mut shelf = Shelf::default();
        shelf.list(&[a.clone(), b.clone()], &none, false);
        shelf.list(&[c.clone(), b.clone(), a.clone()], &none, true);
        assert_eq!(handles(&shelf), ["1", "2", "3"]);
        // One that is gone leaves its place empty, at the end not even that.
        shelf.list(std::slice::from_ref(&b), &none, true);
        assert_eq!(handles(&shelf), ["1", "2"]);
        shelf.list(&[c, b, a], &none, false);
        assert_eq!(handles(&shelf), ["3", "2", "1"]);
    }

    #[test]
    fn the_arrows_turn_whole_cards_over_and_stop_at_the_ends() {
        let along = Along::of(6, 0., 420.);
        assert_eq!(along.most, 676.);
        assert_eq!(along.turned(false, 420.), 0.);
        assert_eq!(along.turned(true, 420.), 356.);
        assert_eq!(Along::of(6, -356., 420.).turned(true, 420.), 676.);
        // All of them fit.
        assert_eq!(Along::of(2, 0., 420.).most, 0.);
    }
}
