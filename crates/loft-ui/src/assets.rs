// Changed for Aere Agents.
//! Asset source: the Lucide icons Aere Agents uses, layered over gpui-kit's
//! default component assets. Only listed icons are embedded in the binary.

use gpui_kit::{AssetSource, Result, SharedString};
use std::borrow::Cow;

gpui_kit::assets::icon_assets!(
    AppIcons,
    [
        ArrowLeft,
        ArrowRight,
        ArrowUp,
        ArrowUpRight,
        ArrowDown,
        Bug,
        ChartPie,
        Gauge,
        FoldVertical,
        Hourglass,
        Keyboard,
        RotateCcw,
        TriangleAlert,
        FileDiff,
        Share,
        ScrollText,
        CalendarClock,
        Camera,
        Cookie,
        Download,
        EllipsisVertical,
        Eraser,
        ZoomIn,
        ZoomOut,
        Archive,
        MessagesSquare,
        Ban,
        Bot,
        Brain,
        Check,
        ChevronDown,
        ChevronLeft,
        ChevronUp,
        ChevronsDownUp,
        ChevronsUpDown,
        CornerDownRight,
        Hash,
        Clock,
        Cloud,
        ChevronRight,
        CircleAlert,
        CircleCheck,
        CircleStop,
        CircleX,
        Code,
        Columns2,
        Columns3,
        Copy,
        Ellipsis,
        ExternalLink,
        Eye,
        File,
        FileBraces,
        FileCode,
        FileImage,
        FilePlus,
        FileSpreadsheet,
        FileText,
        Folder,
        FolderOpen,
        FolderPlus,
        FolderTree,
        GitBranch,
        GitMerge,
        GitPullRequest,
        Laptop,
        Layers,
        BookmarkPlus,
        GitCompare,
        GitFork,
        Globe,
        House,
        Loader,
        Minus,
        SquareDashedMousePointer,
        MessageSquare,
        MessageSquareDashed,
        TextQuote,
        Palette,
        FolderGit2,
        Link,
        Link2,
        Unlink2,
        ListFilter,
        Github,
        Info,
        Pin,
        PinOff,
        MessageSquarePlus,
        User,
        RotateCwSquare,
        Expand,
        Smartphone,
        // The Device panel's tools drawer and tabs.
        SlidersHorizontal,
        MapPin,
        Wifi,
        Usb,
        Pencil,
        // The Device panel's 3D model (panel/device_model.rs).
        Rotate3d,
        PictureInPicture2,
        Power,
        Play,
        Tablet,
        Monitor,
        Maximize2,
        Minimize2,
        Moon,
        PanelLeft,
        Paperclip,
        PanelRight,
        Plus,
        Presentation,
        RefreshCw,
        RotateCw,
        Rows2,
        Search,
        Settings,
        ShieldAlert,
        ShieldCheck,
        LockOpen,
        CircleQuestionMark,
        WandSparkles,
        FilePen,
        Hand,
        Sparkles,
        Square,
        SquarePen,
        SquareTerminal,
        Sun,
        Table,
        Trash,
        X,
        LogOut,
        GlobeLock,
        Lock,
        QrCode,
        KeyRound,
        MonitorSmartphone,
        MessageCircleQuestionMark,
        ListChecks,
        Circle,
        CircleDot,
        SquareCheck,
        Volume2,
        VolumeX,
        Music,
        // What a project's agents made and know.
        AppWindow,
        BookOpen,
        Image,
        Workflow,
        Plug,
        // The marketplace.
        Star,
        Briefcase,
        Brush,
        Store,
        // Project actions (`actions.rs`): the icons guessed for them, and
        // a few more a project may name.
        FlaskConical,
        Hammer,
        Rocket,
        Package,
        Database,
        Server,
        Terminal,
        Wrench,
        Zap,
    ]
);

// gpui-kit's own components draw these (its default bundle). Natively that
// bundle is embedded by gpui-kit; in the browser it would be downloaded icon
// by icon, so the web build embeds the same set here instead. The list is
// gpui-kit-assets 0.9.0's `default-icons.txt`: refresh it when bumping
// gpui-kit.
#[cfg(target_arch = "wasm32")]
gpui_kit::assets::icon_assets!(
    KitIcons,
    [
        ALargeSmall,
        ArrowDown,
        ArrowLeft,
        ArrowRight,
        ArrowUp,
        ArrowUpRight,
        Asterisk,
        Ban,
        BatteryCharging,
        BatteryFull,
        BatteryLow,
        BatteryMedium,
        BatteryWarning,
        Battery,
        Bell,
        BookOpen,
        Bot,
        Building2,
        Calendar,
        CaseSensitive,
        ChartPie,
        Check,
        ChevronDown,
        ChevronLeft,
        ChevronRight,
        ChevronUp,
        ChevronsUpDown,
        CircleAlert,
        CircleCheck,
        CircleUser,
        CircleX,
        Close,
        Copy,
        Cpu,
        Dash,
        Delete,
        EllipsisVertical,
        Ellipsis,
        ExternalLink,
        EyeOff,
        Eye,
        FileText,
        File,
        FolderClosed,
        FolderOpen,
        Folder,
        Frame,
        GalleryVerticalEnd,
        Github,
        Globe,
        HardDrive,
        HeartOff,
        Heart,
        Inbox,
        Info,
        Inspector,
        LayoutDashboard,
        LoaderCircle,
        Loader,
        Map,
        Maximize,
        MemoryStick,
        Menu,
        Mic,
        Minimize,
        Minus,
        Moon,
        Network,
        Palette,
        PanelBottomOpen,
        PanelBottom,
        PanelLeftClose,
        PanelLeftOpen,
        PanelLeft,
        PanelRightClose,
        PanelRightOpen,
        PanelRight,
        Pause,
        Play,
        Plus,
        Redo2,
        Redo,
        RefreshCw,
        Replace,
        ResizeCorner,
        RotateCw,
        Search,
        Settings2,
        Settings,
        SortAscending,
        SortDescending,
        SquareTerminal,
        Square,
        StarFill,
        StarOff,
        Star,
        Sun,
        ThumbsDown,
        ThumbsUp,
        TriangleAlert,
        Undo2,
        Undo,
        User,
        WindowClose,
        WindowMaximize,
        WindowMinimize,
        WindowRestore
    ]
);

/// gpui-kit's default icons.
#[cfg(not(target_arch = "wasm32"))]
fn kit_icons() -> impl AssetSource {
    gpui_kit::assets::Assets
}

#[cfg(target_arch = "wasm32")]
fn kit_icons() -> impl AssetSource {
    KitIcons
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some(svg) = brand_svg(path).or_else(|| own_svg(path)) {
            return Ok(Some(Cow::Borrowed(svg)));
        }
        match AppIcons.load(path)? {
            Some(bytes) => Ok(Some(bytes)),
            None => kit_icons().load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut out = AppIcons.list(path)?;
        out.extend(kit_icons().list(path)?);
        Ok(out)
    }
}

/// Agent logos. Claude, OpenAI and Copilot are from Simple Icons (CC0), and
/// OpenCode's is our own simple glyph. The marks belong to their owners.
fn brand_svg(path: &str) -> Option<&'static [u8]> {
    Some(match path {
        "brand/claude.svg" => include_bytes!("../assets/brand/claude.svg"),
        "brand/openai.svg" => include_bytes!("../assets/brand/openai.svg"),
        "brand/opencode.svg" => include_bytes!("../assets/brand/opencode.svg"),
        "brand/copilot.svg" => include_bytes!("../assets/brand/copilot.svg"),
        // kirodotdev/KiroCrew, website/src/assets/kiro-ghost-mark.svg.
        "brand/kiro.svg" => include_bytes!("../assets/brand/kiro.svg"),
        _ => return None,
    })
}

/// Drawings of our own that aren't Lucide's.
fn own_svg(path: &str) -> Option<&'static [u8]> {
    Some(match path {
        crate::spinner::SPOKES => include_bytes!("../assets/spinner/spokes.svg"),
        crate::pay::KEY => include_bytes!("../assets/pay/key.svg"),
        "icons/settings.svg" => include_bytes!("../assets/settings/gear.svg"),
        "canvas/cursor.svg" => include_bytes!("../assets/canvas/cursor.svg"),
        _ => return crate::named::drawing(path).or_else(|| crate::settings::drawing(path)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::assets::IconName;

    #[test]
    fn our_own_drawings_are_bundled() {
        for path in [crate::spinner::SPOKES, crate::pay::KEY] {
            let found = Assets.load(path).ok().flatten();
            assert!(found.is_some_and(|svg| svg.starts_with(b"<svg")), "{path}");
        }
    }

    #[test]
    fn browser_tab_speaker_icons_are_bundled() {
        for icon in [IconName::Volume2, IconName::VolumeX] {
            let found = Assets.load(&icon.path()).ok().flatten();
            assert!(found.is_some(), "{} isn't bundled", icon.path());
        }
    }

    #[test]
    fn settings_gear_uses_six_tooth_24x24_path() {
        let expected = "M9.9 5.4L10.3 2.3L13.7 2.3L14.1 5.4A7 7 0 0 1 16.7 6.8L19.6 5.7L21.3 8.6L18.8 10.5A7 7 0 0 1 18.7 13.7L21.3 15.2L19.4 18.3L16.9 17.1A7 7 0 0 1 14 18.7L13.6 21.6L10.2 21.6L9.9 18.6A7 7 0 0 1 7.1 17.1L4.5 18.2L2.9 15.3L5.2 13.5A7 7 0 0 1 5.3 10.5L2.7 8.6L4.6 5.7L7.3 6.9ZM12 9.1A2.9 2.9 0 1 0 12.1 14.9 2.9 2.9 0 0 0 12 9.1";
        for path in [
            "settings/gear.svg",
            "icons/settings.svg",
            "canvas/cursor.svg",
        ] {
            let bytes = Assets.load(path).ok().flatten().unwrap();
            let text = std::str::from_utf8(&bytes).unwrap();
            assert!(text.contains(r#"viewBox="0 0 24 24""#), "{path}");
            if path != "canvas/cursor.svg" {
                assert!(text.contains(expected), "{path}: {text}");
                assert!(text.contains(r#"stroke-width="2.2""#), "{path}");
            }
        }
    }
}
