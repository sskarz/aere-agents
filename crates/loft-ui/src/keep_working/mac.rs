// Changed for Aere Agents: new here.
//! The app's mark in the Mac's menu bar.

use super::{Pressed, Row, Shown};
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAccessibility as _, NSApplication, NSBezierPath, NSCellImagePosition, NSColor,
    NSCompositingOperation, NSGraphicsContext, NSImage, NSLineCapStyle, NSMenu, NSMenuDelegate,
    NSMenuItem, NSStatusBar, NSStatusItem, NSVariableStatusItemLength,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString, ns_string};
use std::cell::RefCell;
use tokio::sync::mpsc::UnboundedSender;

pub(super) struct Mark {
    rows: Retained<Rows>,
    menu: Retained<NSMenu>,
    item: Option<Retained<NSStatusItem>>,
}

/// What the menu is made of when it opens, and who hears of a press.
struct Ivars {
    shown: RefCell<Shown>,
    /// Those of the open menu: a row says which by its tag.
    presses: RefCell<Vec<Pressed>>,
    pressed: UnboundedSender<Pressed>,
}

define_class!(
    // SAFETY: `NSObject` has no subclassing requirements, and AppKit calls a menu's delegate and its rows' target on the main thread only.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "AereMenuBarRows"]
    #[ivars = Ivars]
    struct Rows;

    unsafe impl NSObjectProtocol for Rows {}

    unsafe impl NSMenuDelegate for Rows {
        #[unsafe(method(menuNeedsUpdate:))]
        fn menu_needs_update(&self, menu: &NSMenu) {
            self.fill(menu);
        }
    }

    impl Rows {
        #[unsafe(method(aerePress:))]
        fn press(&self, row: &NSMenuItem) {
            let presses = self.ivars().presses.borrow();
            let what = usize::try_from(row.tag()).ok().and_then(|at| presses.get(at));
            if let Some(what) = what {
                _ = self.ivars().pressed.send(what.clone());
            }
        }
    }
);

impl Rows {
    fn new(mtm: MainThreadMarker, pressed: UnboundedSender<Pressed>) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Ivars {
            shown: RefCell::default(),
            presses: RefCell::default(),
            pressed,
        });
        // SAFETY: `NSObject`'s designated initialiser.
        unsafe { msg_send![super(this), init] }
    }

    fn fill(&self, menu: &NSMenu) {
        let mtm = self.mtm();
        menu.removeAllItems();
        let mut presses = self.ivars().presses.borrow_mut();
        presses.clear();
        for row in self.ivars().shown.borrow().rows() {
            let (words, what) = match row {
                Row::Between => {
                    menu.addItem(&NSMenuItem::separatorItem(mtm));
                    continue;
                }
                Row::Says(words) => (words, None),
                Row::Press(words, what) => (words, Some(what)),
            };
            let action = what.is_some().then_some(sel!(aerePress:));
            // SAFETY: the selector is one of this class, with the row as its one argument.
            let item = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(mtm),
                    &NSString::from_str(&words),
                    action,
                    ns_string!(""),
                )
            };
            item.setEnabled(what.is_some());
            if let Some(what) = what {
                item.setTag(presses.len().cast_signed());
                presses.push(what);
                let target: &AnyObject = self;
                // SAFETY: a row holds its target weakly; `Mark` keeps this one for as long as the menu.
                unsafe { item.setTarget(Some(target)) };
            }
            menu.addItem(&item);
        }
    }
}

impl Mark {
    /// `None`: not on the main thread, where there is no menu bar.
    pub(super) fn new(pressed: UnboundedSender<Pressed>) -> Option<Self> {
        let mtm = MainThreadMarker::new()?;
        let rows = Rows::new(mtm, pressed);
        let menu = NSMenu::new(mtm);
        menu.setAutoenablesItems(false);
        menu.setDelegate(Some(ProtocolObject::from_ref(&*rows)));
        let item = None;
        Some(Mark { rows, menu, item })
    }

    pub(super) fn shows(&mut self, shown: Option<&Shown>) {
        let bar = NSStatusBar::systemStatusBar();
        let Some(shown) = shown else {
            if let Some(item) = self.item.take() {
                bar.removeStatusItem(&item);
            }
            return;
        };
        self.rows.ivars().shown.replace(shown.clone());
        let item = self.item.get_or_insert_with(|| {
            let item = bar.statusItemWithLength(NSVariableStatusItemLength);
            item.setMenu(Some(&self.menu));
            item
        });
        let Some(button) = item.button(self.rows.mtm()) else {
            return;
        };
        let title = match shown.count() {
            count if count.is_empty() => count,
            count => format!(" {count}"),
        };
        let line = shown.work.line();
        button.setImagePosition(NSCellImagePosition::ImageLeading);
        button.setImage(Some(&picture(shown.work.needs_you > 0)));
        button.setTitle(&NSString::from_str(&title));
        button.setToolTip(Some(&NSString::from_str(&format!("Aere: {line}"))));
        button.setAccessibilityLabel(Some(&NSString::from_str(&format!("Aere, {line}"))));
    }
}

/// The app was hidden as it left. (It is made active only once a window is there.)
pub(super) fn unhides() {
    if let Some(mtm) = MainThreadMarker::new() {
        NSApplication::sharedApplication(mtm).unhideWithoutActivation();
    }
}

fn round(x: f64, y: f64, size: f64) -> Retained<NSBezierPath> {
    let rect = NSRect::new(NSPoint::new(x, y), NSSize::new(size, size));
    NSBezierPath::bezierPathWithOvalInRect(rect)
}

/// A window with the cursor in it, in one colour (macOS picks it for the menu bar). A dot: an agent needs the person.
fn picture(has_dot: bool) -> Retained<NSImage> {
    let draws = RcBlock::new(move |_: NSRect| {
        let Some(on) = NSGraphicsContext::currentContext() else {
            return Bool::NO;
        };
        NSColor::blackColor().set();
        let window = NSRect::new(NSPoint::new(2., 3.5), NSSize::new(14., 11.5));
        let pen = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(window, 2.6, 2.6);
        pen.moveToPoint(NSPoint::new(2., 7.));
        pen.lineToPoint(NSPoint::new(16., 7.));
        pen.moveToPoint(NSPoint::new(5.8, 9.4));
        pen.lineToPoint(NSPoint::new(5.8, 12.4));
        pen.setLineWidth(1.4);
        pen.setLineCapStyle(NSLineCapStyle::Round);
        pen.stroke();
        if has_dot {
            on.setCompositingOperation(NSCompositingOperation::Clear);
            round(11., 0., 7.).fill();
            on.setCompositingOperation(NSCompositingOperation::SourceOver);
            round(12.2, 1.2, 4.6).fill();
        }
        Bool::YES
    });
    let size = NSSize::new(18., 18.);
    let picture = NSImage::imageWithSize_flipped_drawingHandler(size, true, &draws);
    picture.setTemplate(true);
    picture
}
