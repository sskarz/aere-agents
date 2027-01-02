// Changed for Aere Agents.
//! Aere's look: ink on paper, light and dark,
//! appearance settings from `config.toml` (`[ui]`, reloaded live), and a
//! small `Copy` palette views read once per render (no per-row theme clones).

use gpui_kit::component::{ActiveTheme as _, Theme, ThemeMode};
use gpui_kit::{App, Hsla, Pixels, SharedString, Window, px, rgb};
use loft_config::{Paths, UiConfig};
use std::borrow::Cow;
use std::time::SystemTime;

/// Viewports narrower than this (phones and narrow browser windows) stack
/// side-by-side panes and rows instead of squeezing them.
pub(crate) const NARROW_WIDTH: f32 = 640.;

pub(crate) fn is_narrow(window: &Window) -> bool {
    f32::from(window.viewport_size().width) < NARROW_WIDTH
}

/// Dialog width capped to the viewport (leaving margin on both sides on a phone).
pub(crate) fn dialog_width(window: &Window, preferred: f32) -> Pixels {
    let avail = (f32::from(window.viewport_size().width) - 24.).max(260.);
    px(preferred.min(avail))
}

/// Popover width capped to the viewport.
pub(crate) fn popover_width(window: &Window, preferred: f32) -> Pixels {
    let avail = (f32::from(window.viewport_size().width) - 16.).max(260.);
    px(preferred.min(avail))
}

/// Colors and metrics a view needs for one frame. Built once per render.
#[derive(Clone)]
pub struct Palette {
    pub dark: bool,
    pub background: Hsla,
    pub foreground: Hsla,
    pub muted_foreground: Hsla,
    pub faint_foreground: Hsla,
    pub sidebar: Hsla,
    /// The paper under a chat, and under the sidebar. Boxes, cards and side panels lie on it, in `background`.
    pub page: Hsla,
    /// The window's own edge, round both.
    pub frame: Hsla,
    pub elevated: Hsla,
    pub border: Hsla,
    pub muted: Hsla,
    pub hover: Hsla,
    pub selected: Hsla,
    pub bubble: Hsla,
    pub accent: Hsla,
    pub accent_foreground: Hsla,
    pub accent_soft: Hsla,
    pub info: Hsla,
    pub success: Hsla,
    pub warning: Hsla,
    pub warning_soft: Hsla,
    pub danger: Hsla,
    pub danger_soft: Hsla,
    /// Aere's red pen: under a title, for work in the open chat, where
    /// somebody has to answer, and for an answer's part of a chat's tokens.
    /// Nowhere else.
    pub red: Hsla,
    pub mono: SharedString,
    pub mono_size: Pixels,
    pub content_width: Pixels,
    /// Vertical rhythm between timeline rows.
    pub row_gap: Pixels,
}

impl Palette {
    pub fn of(cx: &App) -> Self {
        let theme = cx.theme();
        let c = &theme.colors;
        let (compact, content_width) = match cx.try_global::<AppearanceState>() {
            Some(s) => (s.config.density == "compact", s.config.content_width),
            None => (false, 780.0),
        };
        Self {
            dark: theme.mode.is_dark(),
            background: c.background,
            foreground: c.foreground,
            muted_foreground: c.muted_foreground,
            faint_foreground: c.muted_foreground.opacity(0.7),
            sidebar: c.sidebar,
            page: c.sidebar,
            frame: match theme.mode.is_dark() {
                true => c.background.blend(c.foreground.opacity(0.205)),
                false => c.background,
            },
            elevated: c.popover,
            border: c.border,
            muted: c.muted,
            hover: c.list_hover,
            selected: c.list_active,
            bubble: c.secondary,
            accent: c.primary,
            accent_foreground: c.primary_foreground,
            accent_soft: c.primary.opacity(0.14),
            info: c.info,
            success: c.success,
            warning: c.warning,
            warning_soft: c.warning.opacity(0.10),
            danger: c.danger,
            danger_soft: c.danger.opacity(0.10),
            red: rgb(red(theme.mode.is_dark())).into(),
            mono: theme.mono_font_family.clone(),
            mono_size: theme.mono_font_size,
            content_width: px(content_width.clamp(560.0, 1400.0)),
            row_gap: if compact { px(10.) } else { px(12.) },
        }
    }
}

fn red(dark: bool) -> u32 {
    if dark { 0xff6b6b } else { 0xc92a2a }
}

/// The fonts the app carries, all OFL-1.1: Inter for the interface,
/// JetBrains Mono for code (the cut without ligatures: code shows as it is
/// written) and the one for titles.
pub fn fonts() -> Vec<Cow<'static, [u8]>> {
    macro_rules! fonts {
        ($($file:literal),*) => {
            vec![
                Cow::Borrowed(aere_ink::TITLE_FONT_FILE),
                $(Cow::Borrowed(include_bytes!(concat!("../../loft-web/fonts/", $file)).as_slice())),*
            ]
        };
    }
    fonts!(
        "Inter-Regular.ttf",
        "Inter-Medium.ttf",
        "Inter-SemiBold.ttf",
        "Inter-Bold.ttf",
        "Inter-Italic.ttf",
        "JetBrainsMonoNL-Regular.ttf",
        "JetBrainsMonoNL-Bold.ttf",
        "JetBrainsMonoNL-Italic.ttf"
    )
}

/// The loaded `[ui]` settings plus the config file's mtime for live reload.
pub struct AppearanceState {
    pub config: UiConfig,
    paths: Paths,
    mtime: Option<SystemTime>,
    /// What reduced motion was before the setting turned it on, to give back
    /// to the system's own preference when it is turned off.
    motion_before: Option<bool>,
}

impl gpui_kit::Global for AppearanceState {}

/// Load settings and apply them. Call once at startup.
pub fn init(paths: Paths, cx: &mut App) {
    // The browser loads them before anything else.
    if !crate::host::IS_WEB
        && let Err(err) = cx.text_system().add_fonts(fonts())
    {
        tracing::warn!("couldn't load the fonts: {err:#}");
    }
    let (config, mtime) = load(&paths);
    cx.set_global(AppearanceState {
        config,
        paths,
        mtime,
        motion_before: None,
    });
    apply(cx);
}

/// Whether motion is calmed down: the system's Reduce Motion or the app's.
pub(crate) fn reduce_motion(cx: &App) -> bool {
    cx.reduce_motion() || palette_reduce_motion(cx)
}

fn palette_reduce_motion(cx: &App) -> bool {
    cx.try_global::<AppearanceState>()
        .is_some_and(|state| state.config.reduce_motion)
}

/// Shortcuts the user changed (`[ui.keys]`).
pub fn key_overrides(cx: &App) -> std::collections::BTreeMap<String, String> {
    cx.try_global::<AppearanceState>()
        .map(|s| s.config.keys.clone())
        .unwrap_or_default()
}

/// The selected theme's id (`ui.palette`).
pub fn palette_id(cx: &App) -> Option<String> {
    cx.try_global::<AppearanceState>()
        .map(|s| s.config.palette.clone())
}

/// Whether the tools that today's Aere Agents doesn't have are there (`ui.extras`): on the pages, in the
/// command bar, in the menus and among the shortcuts.
pub fn extras(cx: &App) -> bool {
    (cx.try_global::<AppearanceState>()).is_some_and(|state| state.config.extras)
}

/// As after the switch in Settings.
#[cfg(all(test, feature = "test-support"))]
pub(crate) fn set_extras(on: bool, cx: &mut App) {
    cx.global_mut::<AppearanceState>().config.extras = on;
    apply(cx);
    crate::keymap::apply(cx);
}

/// Re-read `config.toml` if it changed; returns whether anything was applied.
pub fn reload_if_changed(cx: &mut App) -> bool {
    reload(false, cx)
}

/// The app just wrote them: two writes may have one time.
pub fn reload_written(cx: &mut App) -> bool {
    reload(true, cx)
}

fn reload(is_written: bool, cx: &mut App) -> bool {
    let Some(state) = cx.try_global::<AppearanceState>() else {
        return false;
    };
    // Stat before reading/parsing: this runs on a 1s timer on the UI thread.
    let current_mtime = crate::host::modified(&state.paths.config_file());
    if current_mtime == state.mtime && !is_written {
        return false;
    }
    let (config, mtime) = load(&state.paths);
    if mtime == state.mtime && config == state.config {
        return false;
    }
    let changed = config != state.config;
    let keys_changed = config.keys != state.config.keys || config.extras != state.config.extras;
    let state = cx.global_mut::<AppearanceState>();
    state.mtime = mtime;
    state.config = config;
    if changed {
        tracing::info!("appearance settings reloaded");
        apply(cx);
    }
    if keys_changed {
        crate::keymap::apply(cx);
    }
    changed
}

impl AppearanceState {
    pub(crate) fn chat_zoom(&self) -> f32 {
        self.config.chat_zoom
    }
}

/// The chats are drawn `zoom` times as large from now on (`chat_zoom.rs`).
pub(crate) fn keep_chat_zoom(zoom: f32, value: loft_config::SettingValue, cx: &mut App) {
    let Some(state) = cx.try_global::<AppearanceState>() else {
        return;
    };
    let paths = state.paths.clone();
    if let Err(err) = crate::host::write_setting(&paths, &["ui", "chat_zoom"], value) {
        // Still for this session.
        tracing::warn!("couldn't save the size of the chats: {err:#}");
    }
    reload_written(cx);
    cx.global_mut::<AppearanceState>().config.chat_zoom = zoom;
    cx.refresh_windows();
}

/// Toggle light/dark and save it as `ui.theme`, as Settings does; the
/// config file is the source of truth, so an unsaved switch would be undone
/// by the next settings reload.
pub fn toggle_mode(cx: &mut App) {
    let next = if cx.theme().mode.is_dark() {
        "light"
    } else {
        "dark"
    };
    let Some(state) = cx.try_global::<AppearanceState>() else {
        return;
    };
    let paths = state.paths.clone();
    match crate::host::write_setting(
        &paths,
        &["ui", "theme"],
        loft_config::SettingValue::Str(next.into()),
    ) {
        Ok(()) => {
            reload_if_changed(cx);
        }
        Err(err) => {
            // Still switch for this session.
            tracing::warn!("couldn't save the theme: {err:#}");
            cx.global_mut::<AppearanceState>().config.theme = next.into();
            apply(cx);
        }
    }
}

/// Apply the current settings (call again when the system appearance flips).
pub fn apply(cx: &mut App) {
    let config = cx
        .try_global::<AppearanceState>()
        .map(|s| s.config.clone())
        .unwrap_or_default();
    // The system's Reduce Motion stays in force; the app's setting adds to it.
    let mut motion_before = cx
        .try_global::<AppearanceState>()
        .and_then(|s| s.motion_before);
    if let Some(os) = os_reduce_motion() {
        let reduce = config.reduce_motion || os;
        if cx.reduce_motion() != reduce {
            cx.set_reduce_motion(reduce);
        }
    } else if config.reduce_motion && !cx.reduce_motion() {
        motion_before = Some(false);
        cx.set_reduce_motion(true);
    } else if !config.reduce_motion {
        if let Some(before) = motion_before.take() {
            cx.set_reduce_motion(before);
        }
        gpui_kit::base::apply_system_reduce_motion(cx);
    }
    if cx.try_global::<AppearanceState>().is_some() {
        cx.global_mut::<AppearanceState>().motion_before = motion_before;
    }
    let mode = match config.theme.as_str() {
        "light" => ThemeMode::Light,
        "dark" => ThemeMode::Dark,
        _ => ThemeMode::from(cx.window_appearance()),
    };
    Theme::change(mode, None, cx);
    let home = cx
        .try_global::<AppearanceState>()
        .map(|s| s.paths.home.clone())
        .unwrap_or_default();
    let palette = crate::themes::find(&home, &config.palette);
    let sw = palette.swatch(
        mode.is_dark(),
        crate::themes::contrast_factor(&config.contrast),
    );
    let accent_hex = config
        .accent
        .as_deref()
        .and_then(crate::themes::parse_color)
        .unwrap_or(sw.accent);
    let accent: Hsla = rgb(accent_hex).into();
    let on_accent: Hsla = rgb(crate::themes::text_on(accent_hex)).into();
    let c = |v: u32| -> Hsla { rgb(v).into() };
    Theme::update(cx, |theme| {
        // Each blink draws the window again, all day long where a text field has the keys: it stands still once nobody types.
        theme.cursor_blink = gpui_kit::base::input::CursorBlink::default()
            .with_idle_timeout(std::time::Duration::from_secs(10));
        let colors = &mut theme.colors;
        colors.background = c(sw.background);
        colors.foreground = c(sw.foreground);
        colors.sidebar = c(sw.sidebar);
        colors.sidebar_foreground = c(sw.foreground);
        colors.sidebar_border = c(sw.border);
        colors.popover = c(sw.surface);
        colors.popover_foreground = c(sw.foreground);
        colors.border = c(sw.border);
        colors.input = c(sw.input);
        colors.muted = c(sw.muted);
        colors.muted_foreground = c(sw.muted_text);
        colors.list_hover = c(sw.hover);
        colors.list_active = c(sw.selected);
        colors.secondary = c(sw.bubble);
        colors.secondary_foreground = c(sw.foreground);
        colors.accent = c(sw.hover);
        colors.accent_foreground = c(sw.foreground);
        colors.button_secondary = c(sw.selected);
        colors.button_secondary_hover = c(sw.border);
        colors.button_secondary_active = c(sw.border);
        // The face of an icon that is on.
        colors.secondary_active = c(sw.border);
        colors.button_secondary_foreground = c(sw.foreground);
        // The kinds in `buttons.rs`: a menu to pick from, words without a face, a yes that takes something away.
        colors.button = c(sw.background);
        colors.button_foreground = c(sw.foreground);
        colors.button_hover = c(sw.hover);
        colors.button_active = c(sw.selected);
        let red: Hsla = c(red(mode.is_dark()));
        colors.button_danger = red;
        colors.button_danger_hover = red.opacity(0.88);
        colors.button_danger_active = red.opacity(0.78);
        colors.button_danger_foreground = c(sw.background);
        colors.title_bar = c(sw.sidebar);
        colors.primary = accent;
        colors.primary_hover = accent.opacity(0.88);
        colors.primary_foreground = on_accent;
        colors.button_primary = accent;
        colors.button_primary_hover = accent.opacity(0.88);
        colors.button_primary_active = accent.opacity(0.78);
        colors.button_primary_foreground = on_accent;
        colors.ring = accent.opacity(0.55);
        colors.selection = accent.opacity(0.28);
        let (success, info, warning) = if mode.is_dark() {
            (0x8fd6a0, 0x8fb2ff, 0xf0a860)
        } else {
            (0x25632f, 0x2b5fc2, 0x9a4a00)
        };
        colors.success = c(success);
        colors.info = c(info);
        colors.warning = c(warning);
        colors.danger = red;
        // Behind dialogs: dim the window so the dialog stands out.
        colors.overlay = if mode.is_dark() {
            gpui_kit::hsla(0., 0., 0., 0.7)
        } else {
            gpui_kit::hsla(220. / 360., 0.2, 0.08, 0.38)
        };
        let own = |chosen: &Option<String>, ours: &'static str| {
            chosen.clone().map_or(ours.into(), SharedString::from)
        };
        theme.font_family = own(&config.font_family, "Inter");
        theme.mono_font_family = own(&config.mono_font_family, "JetBrains Mono NL");
        theme.font_size = px(config.font_size.clamp(10.0, 24.0));
        theme.mono_font_size = px(config.mono_font_size.clamp(9.0, 22.0));
        theme.radius = px(8.);
        theme.radius_lg = px(14.);
    });
    cx.refresh_windows();
}

#[cfg(all(not(any(test, feature = "test-support")), target_os = "macos"))]
fn os_reduce_motion() -> Option<bool> {
    Some(objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion())
}

#[cfg(not(all(not(any(test, feature = "test-support")), target_os = "macos")))]
fn os_reduce_motion() -> Option<bool> {
    None
}

fn load(paths: &Paths) -> (UiConfig, Option<SystemTime>) {
    let mtime = crate::host::modified(&paths.config_file());
    let config = match crate::host::load_config(paths) {
        Ok(c) => c.ui,
        Err(err) => {
            tracing::warn!(%err, "invalid config.toml; keeping defaults");
            UiConfig::default()
        }
    };
    (config, mtime)
}

pub fn parse_hex(s: &str) -> Option<Hsla> {
    let hex = s.trim().trim_start_matches('#');
    if hex.len() != 6 {
        return None;
    }
    u32::from_str_radix(hex, 16).ok().map(|v| rgb(v).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_parsing() {
        assert!(parse_hex("#6e5bff").is_some());
        assert!(parse_hex("6e5bff").is_some());
        assert!(parse_hex("#fff").is_none());
        assert!(parse_hex("zzzzzz").is_none());
    }
}
