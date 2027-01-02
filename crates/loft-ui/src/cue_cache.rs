// Changed for Aere Agents: new here.
//! Bounded LRU cache of steady-state `CueView` loop frames so repeated
//! thinking/working cycles avoid `tiny-skia` rasterization and Metal uploads.

use aere_cue::{Inks, Job, Picture, Seat, Seen};
use gpui_kit::{App, RenderImage, Window};
use std::sync::Arc;

/// Maximum cached steady-state loop frames per `CueView`.
const MAX_CACHED_FRAMES: usize = 32;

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

struct CachedFrame {
    key: FrameKey,
    origin: (i32, i32),
    image: Option<Arc<RenderImage>>,
}

#[derive(Default)]
pub(super) struct LoopCache {
    pub(super) scope: Option<LoopScope>,
    entries: Vec<CachedFrame>,
}

impl LoopCache {
    pub(super) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(super) fn clear(&mut self, mut window: Option<&mut Window>, cx: &mut App) {
        self.scope = None;
        for entry in self.entries.drain(..) {
            if let Some(image) = entry.image {
                cx.drop_image(image, window.as_deref_mut());
            }
        }
    }

    pub(super) fn get_or_insert(
        &mut self,
        scope: LoopScope,
        key: FrameKey,
        window: &mut Window,
        cx: &mut App,
        raster: impl FnOnce() -> Option<Picture>,
    ) -> ((i32, i32), Option<Arc<RenderImage>>) {
        if self.scope != Some(scope) {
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
            if self.entries.len() >= MAX_CACHED_FRAMES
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

/// Reconstructs a `Picture` from a cached `RenderImage` so Reduce Motion crossfades
/// cleanly from cached loop frames without keeping duplicate BGRA buffers in RAM.
pub(super) fn picture_of(origin: (i32, i32), image: &RenderImage) -> Option<Picture> {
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
