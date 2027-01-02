// Added for Aere Agents.
//! The pictures of plugins as the person's iPhone gets them: small PNGs.
//!
//! What a file from the web asks for is never drawn in this process: the app
//! that is installed beside it draws SVGs in one of its own
//! (`crates/aere-reader`). On a machine without the app those have none.

use aere_reader::{Program, Svgs};
use aere_wire::SmallPicture;
use loft_protocol::ProjectId;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use tokio::sync::Semaphore;

/// As the app draws them: 52 points at two pixels each.
const SIDE: u32 = 104;
/// So many are kept, a few kilobytes each.
const MOST: usize = 300;

/// Whose, and where it is.
pub(crate) type Key = (Option<ProjectId>, String);

#[derive(Clone)]
pub(crate) struct SmallPictures(Arc<Inner>);

struct Inner {
    app: Option<PathBuf>,
    svgs: OnceLock<Option<Svgs>>,
    /// `None`: it is no picture, or can't be drawn here.
    kept: Mutex<HashMap<Key, Option<SmallPicture>>>,
    /// One is unpacked at a time, whoever asks: a large one takes some memory. (SVGs are drawn in a process of their own.)
    turn: Semaphore,
}

impl SmallPictures {
    pub fn new(app: Option<PathBuf>) -> Self {
        Self(Arc::new(Inner {
            app,
            svgs: OnceLock::new(),
            kept: Mutex::default(),
            turn: Semaphore::new(1),
        }))
    }

    /// `None`: it wasn't made yet.
    pub fn kept(&self, key: &Key) -> Option<Option<SmallPicture>> {
        self.all().get(key).cloned()
    }

    fn all(&self) -> MutexGuard<'_, HashMap<Key, Option<SmallPicture>>> {
        self.0.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub async fn of(&self, key: Key, picture: Vec<u8>) -> Option<SmallPicture> {
        let _turn = match aere_reader::is_unpacked_here(&picture) {
            true => Some(self.0.turn.acquire().await.ok()?),
            false => None,
        };
        if let Some(kept) = self.kept(&key) {
            return kept;
        }
        let (this, now) = (self.clone(), tokio::runtime::Handle::current());
        // (Not on a thread that others wait for.)
        let make = move || now.block_on(this.make(picture));
        let small = tokio::task::spawn_blocking(make).await.ok()?;
        let mut all = self.all();
        if all.len() >= MOST {
            all.clear();
        }
        all.insert(key, small.clone());
        small
    }

    async fn make(&self, picture: Vec<u8>) -> Option<SmallPicture> {
        let draw = async |svg| match self.svgs() {
            Some(svgs) => svgs.draw(svg).await,
            None => anyhow::bail!("there is no app beside this"),
        };
        let small = aere_reader::tile(picture, SIDE, draw).await;
        let small =
            small.inspect_err(|err| tracing::debug!("a plugin's picture isn't sent: {err:#}"));
        let small = small.ok()?;
        let mut png = Vec::new();
        let encoder = image::codecs::png::PngEncoder::new(&mut png);
        small.write_with_encoder(encoder).ok()?;
        let is_whole = aere_reader::fills(&small);
        Some(SmallPicture {
            png: png.into(),
            is_whole,
        })
    }

    fn svgs(&self) -> Option<&Svgs> {
        let start = || {
            let app = self.0.app.clone().filter(|app| app.is_file())?;
            Program::new(app).svgs().ok()
        };
        self.0.svgs.get_or_init(start).as_ref()
    }
}

/// The app that this was installed with.
pub(crate) fn app() -> Option<PathBuf> {
    let name = format!("aere-agents{}", std::env::consts::EXE_SUFFIX);
    Some(std::env::current_exe().ok()?.with_file_name(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_png_is_made_small_here_and_an_svg_needs_the_app() {
        let pictures = SmallPictures::new(None);
        let mut png = Vec::new();
        let blue = image::RgbaImage::from_pixel(300, 300, image::Rgba([0, 0, 255, 255]));
        let encoder = image::codecs::png::PngEncoder::new(&mut png);
        blue.write_with_encoder(encoder).unwrap();
        let key = |logo: &str| (None, logo.to_owned());
        let small = pictures.of(key("a"), png).await.unwrap();
        assert!(small.is_whole);
        let read = image::load_from_memory(&small.png.0).unwrap().into_rgba8();
        assert_eq!(read.dimensions(), (SIDE, SIDE));
        assert_eq!(read.get_pixel(50, 50).0, [0, 0, 255, 255]);
        assert!(pictures.kept(&key("a")) == Some(Some(small)));

        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8"/></svg>"#;
        for bytes in [&svg[..], b"nothing"] {
            assert!(pictures.of(key("b"), bytes.to_vec()).await.is_none());
        }
        // (Nor is that tried again and again.)
        assert!(pictures.kept(&key("b")) == Some(None) && pictures.kept(&key("c")).is_none());
    }
}
