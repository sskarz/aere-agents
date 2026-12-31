// Changed for Aere Agents: new here.
//! Slides shown to a room: one at a time on the whole screen, each the real page it is in the sandbox. The arrow keys, space, Page Up and Down
//! (what a clicker sends) and a click turn them; Escape ends it, back at the slide it ended on.
//!
//! They stand in a window of their own over the screen that the design's window is on. A browser has only the one, so there they lie over
//! everything in it, and it is the browser that takes the whole screen.

use crate::its_window::ItsWindow as _;
use crate::panel::page::{ArtifactShown, PageEvent, PageView, frame_drawn};
use crate::reader::Says as _;
use crate::store::{AppStore, request_in};
use gpui_kit::{
    AnyElement, AnyWindowHandle, App, AppContext as _, Context, DispatchPhase, Entity,
    EventEmitter, FocusHandle, Focusable as _, Global, InteractiveElement as _, IntoElement,
    KeyBinding, MouseButton, MouseDownEvent, MouseUpEvent, ParentElement as _, Pixels, Point,
    Render, Size, Styled as _, Subscription, WeakEntity, Window, WindowBounds, WindowKind,
    WindowOptions, actions, canvas, div, px, size,
};
use loft_protocol::{ArtifactId, CanvasSaid, Request, Response};
use std::time::Duration;

const KEY_CONTEXT: &str = "SlidesShown";
/// A press that is let go farther away than this marked words.
const STILL: f32 = 4.;
/// Until it is clear that another app is in front.
const SETTLES: Duration = Duration::from_millis(200);

actions!(
    slides_shown,
    [NextSlide, SlideBefore, FirstSlide, LastSlide, EndSlides]
);

/// The ones that are shown now. Others end them.
#[derive(Default)]
struct Current(Option<WeakEntity<Presenter>>);
impl Global for Current {}

/// Whether slides of `artifact` are on the screen, or about to be.
pub(super) fn is_showing(artifact: &ArtifactId, cx: &App) -> bool {
    let current = cx
        .try_global::<Current>()
        .and_then(|it| it.0.as_ref()?.upgrade());
    current.is_some_and(|it| it.read(cx).slides.artifact == *artifact)
}

/// The slides to show.
pub(super) struct Slides {
    pub artifact: ArtifactId,
    pub version: u32,
    /// In their order.
    pub files: Vec<String>,
    /// The first to be seen.
    pub at: String,
}

/// They are over, in the window they lay over.
pub(super) struct Ended;

/// What is done with the slide it ended on.
type Done = Box<dyn FnOnce(String, &mut App)>;

pub(super) struct Presenter {
    store: Entity<AppStore>,
    slides: Slides,
    shown: Option<Leaf>,
    /// Another is being made ready. The one before stands until it is there.
    next: Option<Leaf>,
    focus: FocusHandle,
    pressed: Option<Point<Pixels>>,
    /// A link led to a page that is no slide.
    is_elsewhere: bool,
    /// It has a window of its own, and has been in front.
    has_window: bool,
    was_in_front: bool,
    /// The window it goes back to.
    owner: Option<AnyWindowHandle>,
    /// It has the whole screen, or asked for it.
    was_whole: bool,
    done: Option<Done>,
    _awake: awake::Awake,
    _subs: Vec<Subscription>,
}

struct Leaf {
    file: String,
    page: Entity<PageView>,
    _subs: [Subscription; 2],
}

impl EventEmitter<Ended> for Presenter {}

/// Show `slides` on the screen that `window` is on. The presenter, where it lies over this very window.
pub(super) fn start(
    store: Entity<AppStore>,
    slides: Slides,
    done: impl FnOnce(String, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> Option<Entity<Presenter>> {
    init(cx);
    let before = cx.default_global::<Current>().0.take();
    if let Some(before) = before.and_then(|before| before.upgrade()) {
        before.update(cx, |before, cx| {
            // (The new ones are in front now.)
            before.owner = None;
            before.ends(cx);
        });
    }
    let done: Done = Box::new(done);
    // (Tests have the one window, too.)
    if crate::host::IS_WEB || cfg!(test) {
        let one = cx.new(|cx| Presenter::new(store, slides, done, None, window, cx));
        if !window.is_fullscreen() {
            window.toggle_fullscreen();
        }
        cx.global_mut::<Current>().0 = Some(one.downgrade());
        return Some(one);
    }
    let owner = window.window_handle();
    let display = window.display(cx);
    let covers = display.as_ref().map(|display| display.bounds());
    let covers = covers.unwrap_or_else(|| window.bounds());
    let is_mac = cfg!(target_os = "macos");
    // (There a full screen is a space of its own, which slides in. It has the Dock and the menu bar put away already.)
    let hides_dock = is_mac && !window.is_fullscreen();
    let options = WindowOptions {
        window_bounds: Some(match is_mac {
            true => WindowBounds::Windowed(covers),
            false => WindowBounds::Fullscreen(covers),
        }),
        titlebar: None,
        kind: match is_mac {
            true => WindowKind::PopUp,
            false => WindowKind::Normal,
        },
        is_movable: false,
        is_minimizable: false,
        display_id: display.map(|display| display.id()),
        ..Default::default()
    };
    let opened = cx.open_window(options, |window, cx| {
        let one = cx.new(|cx| Presenter::new(store, slides, done, Some(owner), window, cx));
        cx.global_mut::<Current>().0 = Some(one.downgrade());
        window.set_window_title("Slides");
        if hides_dock {
            window.toggle_simple_fullscreen();
        }
        one
    });
    if let Err(err) = opened {
        tracing::error!("slides: {err:#}");
    }
    None
}

fn init(cx: &mut App) {
    if cx.has_global::<Current>() {
        return;
    }
    cx.set_global(Current::default());
    let ctx = Some(KEY_CONTEXT);
    let mut keys = Vec::new();
    for key in ["right", "down", "pagedown", "enter", "space"] {
        keys.push(KeyBinding::new(key, NextSlide, ctx));
    }
    for key in ["left", "up", "pageup", "backspace", "shift-space"] {
        keys.push(KeyBinding::new(key, SlideBefore, ctx));
    }
    keys.push(KeyBinding::new("home", FirstSlide, ctx));
    keys.push(KeyBinding::new("end", LastSlide, ctx));
    keys.push(KeyBinding::new("escape", EndSlides, ctx));
    cx.bind_keys(keys);
}

impl Presenter {
    fn new(
        store: Entity<AppStore>,
        slides: Slides,
        done: Done,
        owner: Option<AnyWindowHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut subs = vec![
            // However it ends: its window may be closed from outside, too.
            cx.on_release(|this, cx| {
                let (done, at) = (this.done.take(), this.slides.at.clone());
                let owner = this.owner;
                // (Its window is just being taken down.)
                cx.defer(move |cx| {
                    if let Some(owner) = owner.filter(|_| crate::windows::is_in_front(cx)) {
                        _ = owner.update(cx, |_, window, _| window.activate_window());
                    }
                    if let Some(done) = done {
                        done(at, cx);
                    }
                });
            }),
        ];
        if owner.is_some() {
            // (Another app in front: it doesn't come back over what the person does next.)
            subs.push(cx.observe_window_activation(window, |this, window, cx| {
                this.was_in_front |= window.is_window_active();
                // (Its own window goes and comes back as it takes the whole screen, and on a Mac isn't one of those that `is_in_front` knows.)
                cx.spawn_in(window, async |this, cx| {
                    cx.background_executor().timer(SETTLES).await;
                    _ = this.update_here(cx, |this, window, cx| {
                        let is_there = window.is_window_active() || crate::windows::is_in_front(cx);
                        if this.was_in_front && !is_there {
                            this.ends(cx);
                        }
                        // (Some of Linux's desktops don't hear that from a window they don't know yet.)
                        if is_there && !cfg!(target_os = "macos") && !this.was_whole {
                            this.was_whole = true;
                            if !window.is_fullscreen() {
                                window.toggle_fullscreen();
                            }
                        }
                    });
                })
                .detach();
            }));
        } else {
            // (The browser takes Escape for itself.)
            subs.push(cx.observe_window_bounds(window, |this, window, cx| {
                let is_whole = window.is_fullscreen();
                if this.was_whole && !is_whole {
                    this.ends(cx);
                }
                this.was_whole = is_whole;
            }));
        }
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let mut this = Self {
            store,
            slides,
            shown: None,
            next: None,
            focus,
            pressed: None,
            has_window: owner.is_some(),
            is_elsewhere: false,
            was_in_front: false,
            owner,
            was_whole: false,
            done: Some(done),
            _awake: awake::Awake::new(),
            _subs: subs,
        };
        this.opens(window, cx);
        this
    }

    /// The slide it is at, as a page of its own: what moves in it begins anew each time.
    /// (One at a time: those that are passed over on the way are never opened.)
    fn opens(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = self.next.as_ref().map(|next| next.page.read(cx));
        if next.is_some_and(PageView::is_on_its_way) {
            return;
        }
        let (store, id) = (self.store.clone(), self.slides.artifact.clone());
        let what = ArtifactShown {
            version: Some(self.slides.version),
            play: Some(self.slides.at.clone()),
        };
        let page = cx.new(|cx| {
            let mut page = PageView::for_artifact(store, id, what, window, cx);
            page.is_stage();
            page
        });
        let subs = [
            cx.subscribe(&page, |this, page, event, cx| match event {
                // A link of the slide's led to another. (Not once the person turned: the next one is on its way.)
                PageEvent::Canvas(CanvasSaid::Plays { file })
                    if this.page() == Some(&page) && this.next.is_none() =>
                {
                    // (One that is no slide: it goes on from the one that led there.)
                    let is_slide = this.slides.files.contains(file);
                    if is_slide {
                        this.slides.at = file.clone();
                    }
                    this.is_elsewhere = !is_slide;
                }
                PageEvent::Escape => this.ends(cx),
                _ => {}
            }),
            cx.observe_in(&page, window, |this, page, window, cx| {
                let Some(next) = this.next.as_ref().filter(|next| next.page == page) else {
                    return;
                };
                let is_wanted = next.file == this.slides.at;
                if !is_wanted {
                    this.opens(window, cx);
                } else if page.read(cx).is_settled() {
                    cx.notify();
                }
            }),
        ];
        let file = self.slides.at.clone();
        self.next = Some(Leaf {
            file,
            page,
            _subs: subs,
        });
        cx.notify();
    }

    fn page(&self) -> Option<&Entity<PageView>> {
        self.shown.as_ref().map(|leaf| &leaf.page)
    }

    /// The new one takes the place of the one before as soon as there is something to see.
    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let at = &self.slides.at;
        let is_there = |next: &Leaf| next.file == *at && next.page.read(cx).is_settled();
        if self.next.as_ref().is_some_and(is_there) {
            self.shown = self.next.take();
            // (The one before may have gone elsewhere while this one was made ready.)
            self.is_elsewhere = false;
        }
        // The slide has the keys that aren't Aere's. (Those come here first.)
        if let Some(page) = self.page() {
            let focus = page.read(cx).focus_handle(cx);
            if !focus.is_focused(window) {
                window.focus(&focus, cx);
            }
        }
    }

    // -- Turning ------------------------------------------------------------------

    /// (Past the last one, or before the first: it stays.)
    fn turns(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let files = &self.slides.files;
        let at = files.iter().position(|file| *file == self.slides.at);
        // (Back from a page that is no slide is to the slide that led there.)
        let by = by + isize::from(self.is_elsewhere && by < 0);
        if let Some(to) = at.unwrap_or(0).checked_add_signed(by) {
            self.goes(to, window, cx);
        }
    }

    fn goes(&mut self, to: usize, window: &mut Window, cx: &mut Context<Self>) {
        let there = self.slides.files.get(to);
        if let Some(there) = there.filter(|there| **there != self.slides.at || self.is_elsewhere) {
            self.is_elsewhere = false;
            self.slides.at = there.clone();
            self.opens(window, cx);
        }
    }

    pub(super) fn ends(&mut self, cx: &mut Context<Self>) {
        if self.has_window {
            let me = cx.entity().downgrade();
            // (It may be its own window that is being drawn.)
            cx.defer(move |cx| {
                for window in cx.windows() {
                    let mine = window.downcast::<Self>();
                    let is_it =
                        mine.is_some_and(|it| it.entity(cx).is_ok_and(|it| it.downgrade() == me));
                    if is_it {
                        _ = window.update(cx, |_, window, _| window.remove_window());
                    }
                }
            });
        } else {
            cx.emit(Ended);
        }
    }

    fn let_go(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(moved) = self.pressed.take().map(|down| at - down) else {
            return;
        };
        if f32::from(moved.x).hypot(f32::from(moved.y)) < STILL {
            self.clicked(at, window, cx);
        }
    }

    /// A click on something of the slide's is the slide's; anywhere else it goes on.
    fn clicked(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(page) = self.page() else {
            return;
        };
        let there = page.read(cx);
        let is_on_it = there.bounds().is_some_and(|bounds| bounds.contains(&at));
        let asks = (there.id().cloned()).zip(there.page_point(at).filter(|_| is_on_it));
        let Some((id, (x, y))) = asks else {
            return self.turns(1, window, cx);
        };
        let from = (self.slides.at.clone(), self.is_elsewhere);
        let (x, y) = (x.into(), y.into());
        let request = Request::ArtifactTakesPress { id, x, y };
        let (store, handle) = (self.store.clone(), window.window_handle());
        request_in(&store, request, cx, move |this, answer, cx| {
            let is_its = !matches!(answer, Ok(Response::TakesPress { is_it: false }));
            if is_its || (&this.slides.at, this.is_elsewhere) != (&from.0, from.1) {
                return;
            }
            let me = cx.entity().downgrade();
            cx.defer(move |cx| {
                _ = handle.update(cx, |_, window, cx| {
                    _ = me.update(cx, |this, cx| this.turns(1, window, cx));
                });
            });
        });
    }
}

/// How large a slide is where `room` is all there is.
fn fits(room: Size<Pixels>) -> Size<Pixels> {
    let (wide, high) = PageView::STAGE;
    let (wide, high) = (wide as f32, high as f32);
    let scale = (f32::from(room.width) / wide).min(f32::from(room.height) / high);
    size(px((wide * scale).round()), px((high * scale).round()))
}

impl Render for Presenter {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.has_window {
            frame_drawn(window);
        }
        self.follow(window, cx);
        let room = window.viewport_size();
        let slide = fits(room);
        let under = self.next.as_ref().map(|next| &next.page);
        let all = div()
            .id("slides")
            .says("Slides")
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus);
        #[cfg(all(test, feature = "test-support"))]
        let all = all.debug_selector(|| "slides".into());
        // (Before the page has them, which keeps what it gets, and wherever they are: nothing else is there.)
        let me = cx.entity().downgrade();
        let listens = move |_, (), window: &mut Window, _: &mut App| {
            let it = me.clone();
            window.on_mouse_event(move |event: &MouseDownEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture {
                    _ = it.update(cx, |this, _| {
                        let is_left = event.button == MouseButton::Left;
                        this.pressed = is_left.then_some(event.position);
                    });
                }
            });
            window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture {
                    _ = me.update(cx, |this, cx| this.let_go(event.position, window, cx));
                }
            });
        };
        let listens = canvas(|_, _, _| {}, listens).absolute().size_full();
        let leaf = |page: &Entity<PageView>| div().absolute().size_full().child(page.clone());
        all.occlude()
            .w(room.width)
            .h(room.height)
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui_kit::black())
            .on_action(cx.listener(|this, _: &NextSlide, window, cx| this.turns(1, window, cx)))
            .on_action(cx.listener(|this, _: &SlideBefore, window, cx| this.turns(-1, window, cx)))
            .on_action(cx.listener(|this, _: &FirstSlide, window, cx| this.goes(0, window, cx)))
            .on_action(cx.listener(|this, _: &LastSlide, window, cx| {
                let last = this.slides.files.len().saturating_sub(1);
                this.goes(last, window, cx);
            }))
            .on_action(cx.listener(|this, _: &EndSlides, window, cx| {
                if this.was_whole && !this.has_window {
                    window.toggle_fullscreen();
                }
                this.ends(cx);
            }))
            .child(
                div()
                    .relative()
                    .w(slide.width)
                    .h(slide.height)
                    .overflow_hidden()
                    // As large as it will be, and out of sight until it has something to show.
                    .children(under.map(leaf))
                    .children(self.page().map(|page| leaf(page).occlude())),
            )
            .child(listens)
    }
}

/// Over everything in the window, wherever it is drawn from.
pub(super) fn over(presenter: &Entity<Presenter>) -> AnyElement {
    let all = gpui_kit::anchored()
        .position(Point::default())
        .child(presenter.clone());
    gpui_kit::deferred(all)
        .with_priority(usize::MAX)
        .into_any_element()
}

/// The display doesn't go dark while slides stand on it, as long as one of these is there.
mod awake {
    #[cfg(target_os = "macos")]
    use objc2::{rc::Retained, runtime::NSObjectProtocol, runtime::ProtocolObject};
    #[cfg(target_os = "macos")]
    use objc2_foundation::{NSActivityOptions, NSProcessInfo, NSString};

    pub(super) struct Awake(
        #[cfg(target_os = "macos")] Retained<ProtocolObject<dyn NSObjectProtocol>>,
    );

    impl Awake {
        #[cfg(target_os = "macos")]
        pub(super) fn new() -> Self {
            let what =
                NSActivityOptions::IdleDisplaySleepDisabled | NSActivityOptions::UserInitiated;
            let why = NSString::from_str("Showing slides");
            Self(NSProcessInfo::processInfo().beginActivityWithOptions_reason(what, &why))
        }

        // (Elsewhere the person's own settings hold.)
        #[cfg(not(target_os = "macos"))]
        pub(super) fn new() -> Self {
            Self()
        }
    }

    #[cfg(target_os = "macos")]
    impl Drop for Awake {
        #[allow(unsafe_code)]
        fn drop(&mut self) {
            // SAFETY: it is what `beginActivityWithOptions_reason` gave out, and ends once.
            unsafe { NSProcessInfo::processInfo().endActivity(&self.0) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slide_is_as_large_as_the_screen_lets_it() {
        for (screen, slide) in [
            ((2560., 1664.), (2560., 1440.)),
            ((3440., 1440.), (2560., 1440.)),
            ((1280., 720.), (1280., 720.)),
        ] {
            let (wide, high) = screen;
            let got = fits(size(px(wide), px(high)));
            assert_eq!((f32::from(got.width), f32::from(got.height)), slide);
        }
    }
}
