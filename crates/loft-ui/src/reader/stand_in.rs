// Changed for Aere Agents: new here.
//! A computer with a screen reader on, for the tests: GPUI's own stand-in never turns one on. Its windows draw nothing, keep what a reader is
//! told, and take what it asks for.

use futures::channel::oneshot;
use gpui::accesskit::{ActionRequest, TreeUpdate};
use gpui::{
    A11yCallbacks, ActivityGuard, AnyWindowHandle, AppCell, Application, BackgroundExecutor,
    Bounds, Capslock, ClipboardItem, CursorStyle, DispatchEventResult, DisplayId,
    DummyKeyboardMapper, ForegroundExecutor, GpuSpecs, HeadlessAtlas, Keymap, Menu, MenuItem,
    Modifiers, NoopTextSystem, OperatingSystem, PathPromptOptions, Pixels, Platform, PlatformAtlas,
    PlatformDisplay, PlatformInfo, PlatformInput, PlatformInputHandler, PlatformKeyboardLayout,
    PlatformKeyboardMapper, PlatformTarget, PlatformTextSystem, PlatformWindow, Point,
    PromptButton, PromptLevel, RequestFrameOptions, Scene, Size, Task, TestAppContext,
    ThermalState, WindowAppearance, WindowBackgroundAppearance, WindowBounds, WindowControlArea,
    WindowParams, WindowVisibility, point, px, size,
};
use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, WindowHandle,
};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

type Result<T> = anyhow::Result<T>;

/// The screen, and the window that fills it.
const SCREEN: Size<Pixels> = size(px(1200.), px(800.));

/// What the reader knows, and how it asks.
#[derive(Default)]
struct Heard {
    tree: Option<TreeUpdate>,
    asks: Option<Box<dyn Fn(ActionRequest)>>,
    draws: Option<Box<dyn FnMut(RequestFrameOptions)>>,
}

/// The reader's side of the windows.
#[derive(Clone, Default)]
pub(crate) struct Reader(Rc<RefCell<Heard>>);

impl Reader {
    /// All that is in the window that was drawn last.
    pub(crate) fn tree(&self) -> TreeUpdate {
        let heard = self.0.borrow();
        heard
            .tree
            .clone()
            .expect("a window was drawn for the reader")
    }

    /// The screen is ready for the next picture.
    pub(crate) fn draws(&self) {
        let draws = self.0.borrow_mut().draws.take();
        let mut draws = draws.expect("a window is open");
        draws(RequestFrameOptions::default());
        self.0.borrow_mut().draws.get_or_insert(draws);
    }

    pub(crate) fn asks(&self, request: ActionRequest) {
        let heard = self.0.borrow();
        heard.asks.as_ref().expect("a window is open")(request);
    }
}

/// `cx`, with everything it opens from now on on a computer whose reader is on. (GPUI's test windows draw as soon as something changed, these
/// only with [`Reader::draws`], as real ones do.)
#[allow(unsafe_code)]
pub(crate) fn turn_on(cx: &mut TestAppContext) -> Reader {
    let reader = Reader::default();
    let app = Application::with_platform(Rc::new(Computer {
        reader: reader.clone(),
        background: cx.background_executor.clone(),
        foreground: cx.foreground_executor.clone(),
    }));
    // SAFETY: an `Application` is a struct of one field, this one; `transmute` sees to it that both have the same size, so it is all there is.
    cx.app = unsafe { std::mem::transmute::<Application, Rc<AppCell>>(app) };
    reader
}

struct Computer {
    reader: Reader,
    background: BackgroundExecutor,
    foreground: ForegroundExecutor,
}

#[derive(Debug)]
struct Screen;

impl PlatformDisplay for Screen {
    fn id(&self) -> DisplayId {
        DisplayId::new(1)
    }
    fn uuid(&self) -> Result<uuid::Uuid> {
        Ok(uuid::Uuid::nil())
    }
    fn bounds(&self) -> Bounds<Pixels> {
        Bounds::new(Point::default(), SCREEN)
    }
    fn refresh_interval(&self) -> Option<Duration> {
        Some(Duration::from_millis(16))
    }
}

struct Keys;

impl PlatformKeyboardLayout for Keys {
    fn id(&self) -> &str {
        "stand-in"
    }
    fn name(&self) -> &str {
        "stand-in"
    }
}

/// Nobody answers.
fn nobody<T>() -> oneshot::Receiver<T> {
    oneshot::channel().1
}

impl Platform for Computer {
    fn platform_info(&self) -> PlatformInfo {
        PlatformInfo {
            os: match cfg!(target_os = "macos") {
                true => OperatingSystem::Mac,
                false => OperatingSystem::Linux,
            },
            target: PlatformTarget::Native,
        }
    }
    fn background_executor(&self) -> BackgroundExecutor {
        self.background.clone()
    }
    fn foreground_executor(&self) -> ForegroundExecutor {
        self.foreground.clone()
    }
    fn text_system(&self) -> Arc<dyn PlatformTextSystem> {
        Arc::new(NoopTextSystem)
    }
    fn displays(&self) -> Vec<Rc<dyn PlatformDisplay>> {
        vec![Rc::new(Screen)]
    }
    fn primary_display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        Some(Rc::new(Screen))
    }
    fn active_window(&self) -> Option<AnyWindowHandle> {
        None
    }
    fn open_window(
        &self,
        _: AnyWindowHandle,
        params: WindowParams,
    ) -> Result<Box<dyn PlatformWindow>> {
        Ok(Box::new(Pane {
            reader: self.reader.clone(),
            bounds: params.bounds,
            atlas: Arc::new(HeadlessAtlas::default()),
            typing: None,
        }))
    }
    fn window_appearance(&self) -> WindowAppearance {
        WindowAppearance::Light
    }
    fn prompt_for_paths(
        &self,
        _: PathPromptOptions,
    ) -> oneshot::Receiver<Result<Option<Vec<PathBuf>>>> {
        nobody()
    }
    fn prompt_for_new_path(
        &self,
        _: &Path,
        _: Option<&str>,
    ) -> oneshot::Receiver<Result<Option<PathBuf>>> {
        nobody()
    }
    fn can_select_mixed_files_and_dirs(&self) -> bool {
        true
    }
    fn thermal_state(&self) -> ThermalState {
        ThermalState::Nominal
    }
    fn prevent_idle_sleep(&self, _: &str) -> Task<Result<ActivityGuard>> {
        Task::ready(Ok(ActivityGuard::new(|| {})))
    }
    fn register_url_scheme(&self, _: &str) -> Task<Result<()>> {
        Task::ready(Ok(()))
    }
    fn app_path(&self) -> Result<PathBuf> {
        anyhow::bail!("a stand-in")
    }
    fn path_for_auxiliary_executable(&self, _: &str) -> Result<PathBuf> {
        anyhow::bail!("a stand-in")
    }
    fn is_cursor_visible(&self) -> bool {
        true
    }
    fn should_auto_hide_scrollbars(&self) -> bool {
        false
    }
    fn read_from_clipboard(&self) -> Option<ClipboardItem> {
        None
    }
    fn write_to_clipboard(&self, _: ClipboardItem) {}
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    fn read_from_primary(&self) -> Option<ClipboardItem> {
        None
    }
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    fn write_to_primary(&self, _: ClipboardItem) {}
    #[cfg(target_os = "macos")]
    fn read_from_find_pasteboard(&self) -> Option<ClipboardItem> {
        None
    }
    #[cfg(target_os = "macos")]
    fn write_to_find_pasteboard(&self, _: ClipboardItem) {}
    fn write_credentials(&self, _: &str, _: &str, _: &[u8]) -> Task<Result<()>> {
        Task::ready(Ok(()))
    }
    fn read_credentials(&self, _: &str) -> Task<Result<Option<(String, Vec<u8>)>>> {
        Task::ready(Ok(None))
    }
    fn delete_credentials(&self, _: &str) -> Task<Result<()>> {
        Task::ready(Ok(()))
    }
    fn keyboard_layout(&self) -> Box<dyn PlatformKeyboardLayout> {
        Box::new(Keys)
    }
    fn keyboard_mapper(&self) -> Rc<dyn PlatformKeyboardMapper> {
        Rc::new(DummyKeyboardMapper)
    }

    fn run(&self, _: Box<dyn FnOnce()>) {}
    fn quit(&self) {}
    fn restart(&self, _: Option<PathBuf>, _: Vec<std::ffi::OsString>) {}
    fn activate(&self, _: bool) {}
    fn hide(&self) {}
    fn hide_other_apps(&self) {}
    fn unhide_other_apps(&self) {}
    fn open_url(&self, _: &str) {}
    fn reveal_path(&self, _: &Path) {}
    fn open_with_system(&self, _: &Path) {}
    fn set_menus(&self, _: Vec<Menu>, _: &Keymap) {}
    fn set_dock_menu(&self, _: Vec<MenuItem>, _: &Keymap) {}
    fn set_cursor_style(&self, _: CursorStyle) {}
    fn hide_cursor_until_mouse_moves(&self) {}
    fn on_displays_changed(&self, _: Box<dyn FnMut()>) {}
    fn on_open_urls(&self, _: Box<dyn FnMut(Vec<String>)>) {}
    fn on_quit(&self, _: Box<dyn FnMut() -> bool>) {}
    fn on_reopen(&self, _: Box<dyn FnMut()>) {}
    fn on_system_sleep(&self, _: Box<dyn FnMut()>) {}
    fn on_system_wake(&self, _: Box<dyn FnMut()>) {}
    fn on_app_menu_action(&self, _: Box<dyn FnMut(&dyn gpui::Action)>) {}
    fn on_will_open_app_menu(&self, _: Box<dyn FnMut()>) {}
    fn on_validate_app_menu_command(&self, _: Box<dyn FnMut(&dyn gpui::Action) -> bool>) {}
    fn on_thermal_state_change(&self, _: Box<dyn FnMut()>) {}
    fn on_keyboard_layout_change(&self, _: Box<dyn FnMut()>) {}
}

struct Pane {
    reader: Reader,
    bounds: Bounds<Pixels>,
    atlas: Arc<HeadlessAtlas>,
    typing: Option<PlatformInputHandler>,
}

impl HasWindowHandle for Pane {
    fn window_handle(&self) -> std::result::Result<WindowHandle<'_>, HandleError> {
        Err(HandleError::NotSupported)
    }
}

impl HasDisplayHandle for Pane {
    fn display_handle(&self) -> std::result::Result<DisplayHandle<'_>, HandleError> {
        Err(HandleError::NotSupported)
    }
}

impl PlatformWindow for Pane {
    fn a11y_init(&self, callbacks: A11yCallbacks) {
        (callbacks.activation)();
        self.reader.0.borrow_mut().asks = Some(callbacks.action);
    }
    fn a11y_tree_update(&self, tree: TreeUpdate) {
        self.reader.0.borrow_mut().tree = Some(tree);
    }

    fn on_request_frame(&self, draws: Box<dyn FnMut(RequestFrameOptions)>) {
        self.reader.0.borrow_mut().draws = Some(draws);
    }

    fn bounds(&self) -> Bounds<Pixels> {
        self.bounds
    }
    fn is_maximized(&self) -> bool {
        false
    }
    fn window_bounds(&self) -> WindowBounds {
        WindowBounds::Windowed(self.bounds)
    }
    fn content_size(&self) -> Size<Pixels> {
        self.bounds.size
    }
    fn resize(&mut self, size: Size<Pixels>) {
        self.bounds.size = size;
    }
    fn scale_factor(&self) -> f32 {
        1.
    }
    fn appearance(&self) -> WindowAppearance {
        WindowAppearance::Light
    }
    fn display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        Some(Rc::new(Screen))
    }
    fn mouse_position(&self) -> Point<Pixels> {
        point(px(-1.), px(-1.))
    }
    fn modifiers(&self) -> Modifiers {
        Modifiers::default()
    }
    fn capslock(&self) -> Capslock {
        Capslock::default()
    }
    fn set_input_handler(&mut self, handler: PlatformInputHandler) {
        self.typing = Some(handler);
    }
    fn take_input_handler(&mut self) -> Option<PlatformInputHandler> {
        self.typing.take()
    }
    fn prompt(
        &self,
        _: PromptLevel,
        _: &str,
        _: Option<&str>,
        _: &[PromptButton],
    ) -> Option<oneshot::Receiver<usize>> {
        Some(nobody())
    }
    fn is_active(&self) -> bool {
        true
    }
    fn visibility(&self) -> WindowVisibility {
        WindowVisibility::Visible
    }
    fn is_hovered(&self) -> bool {
        false
    }
    fn background_appearance(&self) -> WindowBackgroundAppearance {
        WindowBackgroundAppearance::Opaque
    }
    fn is_fullscreen(&self) -> bool {
        false
    }
    fn sprite_atlas(&self) -> Arc<dyn PlatformAtlas> {
        self.atlas.clone()
    }
    fn is_subpixel_rendering_supported(&self) -> bool {
        false
    }
    #[cfg(target_os = "windows")]
    fn get_raw_handle(&self) -> windows::Win32::Foundation::HWND {
        unimplemented!("a stand-in")
    }
    fn gpu_specs(&self) -> Option<GpuSpecs> {
        None
    }

    fn activate(&self) {}
    fn set_title(&mut self, _: &str) {}
    fn set_background_appearance(&self, _: WindowBackgroundAppearance) {}
    fn minimize(&self) {}
    fn zoom(&self) {}
    fn toggle_fullscreen(&self) {}
    fn draw(&self, _: &Scene) {}
    fn update_ime_position(&self, _: Bounds<Pixels>) {}
    fn on_input(&self, _: Box<dyn FnMut(PlatformInput) -> DispatchEventResult>) {}
    fn on_active_status_change(&self, _: Box<dyn FnMut(bool)>) {}
    fn on_visibility_change(&self, _: Box<dyn FnMut(WindowVisibility)>) {}
    fn on_hover_status_change(&self, _: Box<dyn FnMut(bool)>) {}
    fn on_resize(&self, _: Box<dyn FnMut(Size<Pixels>, f32)>) {}
    fn on_moved(&self, _: Box<dyn FnMut()>) {}
    fn on_display_changed(&self, _: Box<dyn FnMut()>) {}
    fn on_should_close(&self, _: Box<dyn FnMut() -> bool>) {}
    fn on_hit_test_window_control(&self, _: Box<dyn FnMut() -> Option<WindowControlArea>>) {}
    fn on_close(&self, _: Box<dyn FnOnce()>) {}
    fn on_appearance_changed(&self, _: Box<dyn FnMut()>) {}
}
