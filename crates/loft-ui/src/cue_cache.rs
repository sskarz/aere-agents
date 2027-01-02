// Changed for Aere Agents: new here.
//! Bounded LRU caches of steady-state Cue loop frames (`CueView` and `CueButton`)
//! so repeated working cycles avoid `tiny-skia` rasterization and Metal uploads.

use aere_cue::{Inks, Job, Picture, Seat, Seen};
use gpui_kit::{App, AsyncApp, RenderImage, Window};
use std::sync::Arc;

/// Maximum cached steady-state loop frames per `CueView`.
const MAX_CACHED_FRAMES: usize = 32;
/// Maximum cached steady-state loop frames per `CueButton` (40 steps across
/// `Peek::PEN = 3.9 s` = 97.5 ms/frame, matching the ~10 Hz spinner cadence).
const MAX_PEEK_CACHED_FRAMES: usize = 40;

/// Stationary rig state under which `aere_cue::draw` depends only on `Perch::seen`.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct LoopScope {
    pub(super) job: Job,
    pub(super) seat: Seat,
    pub(super) inks: Inks,
    pub(super) foot_x_bits: u32,
    pub(super) foot_y_bits: u32,
}

/// Quantized cyclic animation state for `aere_cue::Seen`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct SeenKey {
    eyes_x: i16,
    eyes_y: i16,
    lids_open: bool,
    written: u8,
    lean: i16,
    dots: [u8; 3],
}

impl SeenKey {
    pub(super) fn of(seen: Seen) -> Self {
        let q = |v: f32, steps: f32| (v * steps).round() as i16;
        Self {
            eyes_x: q(seen.eyes.x, 20.),
            eyes_y: q(seen.eyes.y, 20.),
            lids_open: seen.lids > 0.5,
            written: (seen.written.clamp(0., 1.) * 20.).round() as u8,
            lean: q(seen.lean, 4.),
            dots: seen.dots.map(|d| (d.clamp(0., 1.) * 12.).round() as u8),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct FrameKey {
    pub(super) main: SeenKey,
    pub(super) mates: Option<[SeenKey; 2]>,
}

struct CachedFrame<K> {
    key: K,
    origin: (i32, i32),
    image: Option<Arc<RenderImage>>,
}

pub(crate) struct FrameCache<S, K, const MAX: usize> {
    pub(crate) scope: Option<S>,
    entries: Vec<CachedFrame<K>>,
}

impl<S, K, const MAX: usize> Default for FrameCache<S, K, MAX> {
    fn default() -> Self {
        Self {
            scope: None,
            entries: Vec::new(),
        }
    }
}

pub(super) type LoopCache = FrameCache<LoopScope, FrameKey, MAX_CACHED_FRAMES>;
pub(crate) type PeekCache = FrameCache<Inks, u8, MAX_PEEK_CACHED_FRAMES>;

impl<S: PartialEq, K: PartialEq, const MAX: usize> FrameCache<S, K, MAX> {
    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[cfg(all(test, feature = "test-support"))]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn clear(&mut self, mut window: Option<&mut Window>, cx: &mut App) {
        self.scope = None;
        for entry in self.entries.drain(..) {
            if let Some(image) = entry.image {
                cx.drop_image(image, window.as_deref_mut());
            }
        }
    }

    pub(crate) fn get_or_insert(
        &mut self,
        scope: S,
        key: K,
        window: &mut Window,
        cx: &mut App,
        raster: impl FnOnce() -> Option<Picture>,
    ) -> ((i32, i32), Option<Arc<RenderImage>>) {
        if self.scope.as_ref() != Some(&scope) {
            self.clear(Some(window), cx);
            self.scope = Some(scope);
        }
        if let Some(pos) = self.entries.iter().position(|e| e.key == key) {
            let last = self.entries.len() - 1;
            if pos != last {
                let entry = self.entries.remove(pos);
                self.entries.push(entry);
            }
        } else {
            let picture = raster();
            let origin = picture.as_ref().map_or((0, 0), |p| (p.x, p.y));
            let image = picture.as_ref().and_then(super::image_of);
            if self.entries.len() >= MAX
                && let Some(image) = self.entries.remove(0).image
            {
                cx.drop_image(image, Some(window));
            }
            self.entries.push(CachedFrame { key, origin, image });
        }
        self.entries
            .last()
            .map_or(((0, 0), None), |hit| (hit.origin, hit.image.clone()))
    }
}

type DetachFn = Box<dyn FnOnce(&mut AsyncApp)>;

/// Evicts cached Metal atlas textures on the first frame a Cue view leaves the tree.
pub(crate) struct DetachGuard {
    on_detach: Option<DetachFn>,
    cx: AsyncApp,
}

impl DetachGuard {
    pub(crate) fn new(cx: AsyncApp, on_detach: impl FnOnce(&mut AsyncApp) + 'static) -> Self {
        Self {
            on_detach: Some(Box::new(on_detach)),
            cx,
        }
    }
}

impl Drop for DetachGuard {
    fn drop(&mut self) {
        if let Some(on_detach) = self.on_detach.take() {
            // Runs inside `Window::end_frame` while the window is borrowed; deferring onto
            // the foreground executor runs right after so `drop_image(..., None)` visits every window.
            self.cx.spawn(async move |cx| on_detach(cx)).detach();
        }
    }
}

/// Reconstructs a `Picture` from a cached `RenderImage` so Reduce Motion crossfades
/// cleanly from cached loop frames without keeping duplicate BGRA buffers in RAM.
pub(crate) fn picture_of(origin: (i32, i32), image: &RenderImage) -> Option<Picture> {
    let bgra = image.as_bytes(0)?.to_vec();
    let size = image.size(0);
    Some(Picture {
        x: origin.0,
        y: origin.1,
        width: size.width.0.max(0) as u32,
        height: size.height.0.max(0) as u32,
        bgra,
    })
}
