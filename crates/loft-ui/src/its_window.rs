// Added for Aere Agents.
//! A view that goes on after a wait, in the window it began in.
//!
//! GPUI's own `WeakEntity::update_in` gives the window that last drew the view or read it while drawing. With two windows open that is now and
//! then the other one: an arrow key in Settings asked the main window who has the keyboard. The context of `spawn_in` knows which it is.

use gpui_kit::{AsyncWindowContext, Context, WeakEntity, Window};

pub(crate) trait ItsWindow<T> {
    fn update_here<R>(
        &self,
        cx: &mut AsyncWindowContext,
        then: impl FnOnce(&mut T, &mut Window, &mut Context<T>) -> R,
    ) -> anyhow::Result<R>;
}

impl<T: 'static> ItsWindow<T> for WeakEntity<T> {
    fn update_here<R>(
        &self,
        cx: &mut AsyncWindowContext,
        then: impl FnOnce(&mut T, &mut Window, &mut Context<T>) -> R,
    ) -> anyhow::Result<R> {
        cx.update(|window, cx| self.update(cx, |it, cx| then(it, window, cx)))?
    }
}

#[cfg(all(test, feature = "test-support"))]
mod tests {
    use super::*;
    use gpui::{
        AppContext as _, Entity, IntoElement, Render, TestAppContext, VisualTestContext, div,
    };

    /// Reads `other` as it draws itself.
    struct Page {
        other: Option<Entity<Page>>,
    }

    impl Render for Page {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            _ = self
                .other
                .as_ref()
                .map(|other| other.read(cx).other.is_some());
            div()
        }
    }

    #[gpui::test]
    fn a_view_goes_on_in_the_window_it_began_in(cx: &mut TestAppContext) {
        let first = cx.add_window(|_, _| Page { other: None });
        let second = cx.add_window(|_, _| Page { other: None });
        let page = second.root(cx).unwrap();
        // The first window is drawn after the second one, and has read its page.
        let reads = page.clone();
        first
            .update(cx, |this, _, cx| {
                this.other = Some(reads);
                cx.notify();
            })
            .unwrap();
        VisualTestContext::from_window(first.into(), cx).run_until_parked();
        let went_on = cx.new(|_| None);
        let says = went_on.clone();
        second
            .update(cx, |_, window, cx| {
                cx.spawn_in(window, async move |this, cx| {
                    let here = this.update_here(cx, |_, window, _| window.window_handle());
                    says.update(cx, |it, _| *it = here.ok());
                })
                .detach();
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(went_on.read_with(cx, |it, _| *it), Some(second.into()));
    }
}
