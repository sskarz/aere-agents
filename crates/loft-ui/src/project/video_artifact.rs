// Changed for Aere Agents: new here.
//! Video artifact playback inside [`ArtifactView`]: plays in-place via
//! `crate::video::player_filling` when the platform supports it locally
//! (macOS `.mp4`/`.mov`), and falls back cleanly to opening in the system's
//! player (or a host-only notice when `store.is_elsewhere()`).

use super::artifact::ArtifactView;
use crate::buttons::{self, Fits as _};
use crate::store::request_in;
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, Context, IntoElement, ParentElement as _, SharedString, Styled as _, Window,
    div, px,
};
use loft_protocol::{ArtifactKind, Request, Response};
use std::path::PathBuf;

/// Local playback state for a `Kind::Video` artifact.
#[derive(Default)]
pub(super) struct VideoSlot {
    /// Version currently placed or being placed on disk.
    version: Option<u32>,
    /// Local path returned by `Request::PlaceArtifact`.
    path: Option<PathBuf>,
    /// Error returned while placing the video file.
    problem: Option<SharedString>,
    /// Whether a `PlaceArtifact` request is currently in flight.
    loading: bool,
}

impl ArtifactView {
    pub(super) fn is_video(&self) -> bool {
        self.kind() == Some(ArtifactKind::Video)
    }

    /// Release any cached video player and clear placed video state.
    pub(super) fn release_video(&mut self, cx: &mut App) {
        if let Some(path) = self.video.path.take() {
            crate::video::forget(&path, cx);
        }
        self.video.version = None;
        self.video.problem = None;
        self.video.loading = false;
    }

    /// Ensure the active version of a video artifact is placed locally when
    /// running against the local daemon.
    pub(super) fn follow_video(&mut self, cx: &mut Context<Self>) {
        let Some(wanted) = self.version() else {
            return;
        };
        if self.store.read(cx).is_elsewhere() {
            self.release_video(cx);
            return;
        }
        if self.video.version == Some(wanted) {
            return;
        }
        self.release_video(cx);
        self.video.version = Some(wanted);
        self.video.loading = true;
        let request = Request::PlaceArtifact {
            artifact_id: self.id.clone(),
            version: wanted,
        };
        let store = self.store.clone();
        request_in(&store, request, cx, move |this, answer, cx| {
            if this.video.version != Some(wanted) {
                return;
            }
            this.video.loading = false;
            match answer {
                Ok(Response::Text { text }) => {
                    this.video.path = Some(PathBuf::from(text));
                    this.video.problem = None;
                }
                Ok(_) => {
                    this.video.problem = Some("Aere couldn’t open this video.".into());
                }
                Err(err) => {
                    this.video.problem = Some(err.message.into());
                }
            }
            cx.notify();
        });
    }

    /// Active version's format label ("MP4", "MOV", "WEBM") and byte size.
    fn video_meta(&self) -> (String, Option<u64>) {
        let version = self.version();
        let entry = self.versions.iter().find(|of| Some(of.version) == version);
        let format = entry
            .map(|of| of.video.as_str())
            .filter(|ext| !ext.is_empty())
            .map(str::to_ascii_uppercase)
            .unwrap_or_else(|| "Video".to_owned());
        (format, entry.map(|of| of.bytes))
    }

    /// The stage for a video artifact: native in-place player on macOS when
    /// `video::plays` supports the format locally, else a clean fallback card.
    pub(super) fn video_stage(
        &self,
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_elsewhere = self.store.read(cx).is_elsewhere();
        if !is_elsewhere
            && let Some(path) = &self.video.path
            && crate::video::plays(path)
        {
            let version = self.version().unwrap_or(1);
            let key = SharedString::from(format!("artifact-video-{}-v{version}", self.id.0));
            return div()
                .absolute()
                .size_full()
                .p(px(12.))
                .child(crate::video::player_filling(key, path.clone(), window, cx))
                .into_any_element();
        }
        let (format, bytes) = self.video_meta();
        let detail = match bytes {
            Some(bytes) if bytes > 0 => {
                format!(
                    "{format} · {}",
                    crate::workspace::deleting::words::size(bytes)
                )
            }
            _ => format,
        };
        let status = if let Some(problem) = &self.video.problem {
            Some(
                div()
                    .text_sm()
                    .text_color(p.danger)
                    .text_center()
                    .child(problem.clone())
                    .into_any_element(),
            )
        } else if self.video.loading {
            Some(
                div()
                    .text_sm()
                    .text_color(p.muted_foreground)
                    .child("Loading video…")
                    .into_any_element(),
            )
        } else if is_elsewhere {
            Some(
                div()
                    .text_sm()
                    .text_color(p.muted_foreground)
                    .text_center()
                    .child("Open on the host computer to play.")
                    .into_any_element(),
            )
        } else {
            self.video.path.clone().map(|path| {
                let open = buttons::main("open-video-player").on_row();
                #[cfg(all(test, feature = "test-support"))]
                let open = open.debug_selector(|| "open video player".into());
                open.icon(IconName::ExternalLink)
                    .label("Open in Player")
                    .on_click(move |_, _, cx| cx.open_with_system(&path))
                    .into_any_element()
            })
        };
        let icon = div()
            .size(px(56.))
            .rounded_full()
            .bg(p.muted)
            .border_1()
            .border_color(p.border)
            .flex()
            .items_center()
            .justify_center()
            .text_color(p.foreground)
            .child(Icon::new(IconName::Play).size(px(24.)));
        let label = h_flex()
            .items_center()
            .gap(px(6.))
            .text_sm()
            .text_color(p.muted_foreground)
            .child(Icon::new(IconName::Film).size(px(14.)))
            .child(detail);
        v_flex()
            .absolute()
            .size_full()
            .items_center()
            .justify_center()
            .gap(px(12.))
            .px(px(24.))
            .child(icon)
            .child(label)
            .children(status)
            .into_any_element()
    }
}
