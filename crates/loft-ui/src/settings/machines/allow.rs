// Added for Aere Agents.
//! The card in the window when a machine asks and nobody has its page open. On that page it is asked there.

use super::*;

pub(crate) struct AllowView {
    store: Entity<AppStore>,
    just_came: Rc<RefCell<JustCame>>,
    /// The number that a press is on its way for.
    busy: Option<String>,
    /// The number that is asked about.
    code: Option<String>,
    /// Why the last answer didn't arrive.
    error: Option<String>,
    _sub: Subscription,
}

impl AllowView {
    pub fn new(store: &Entity<AppStore>, cx: &mut Context<Self>) -> Self {
        let sub = cx.subscribe(store, |this, store, event, cx| {
            if !matches!(event, crate::store::StoreEvent::MachineAsks) {
                return;
            }
            let asks = store.read(cx).machines.asks.as_ref();
            let asking = asks.and_then(|status| status.asking.as_ref());
            let code = asking.map(|asking| asking.code.clone());
            if this.code == code {
                return cx.notify();
            }
            (this.code, this.busy, this.error) = (code, None, None);
            if let Some(asking) = asking {
                let words = format!("{} wants to connect", asking.name);
                if !crate::settings::shows(crate::settings::Section::Machines, cx) {
                    crate::reader::notes(words);
                }
            }
            cx.notify();
        });
        Self {
            store: store.clone(),
            just_came: Rc::default(),
            busy: None,
            code: None,
            error: None,
            _sub: sub,
        }
    }

    fn stop_screen(&mut self, device: String, cx: &mut Context<Self>) {
        self.error = None;
        let this = cx.weak_entity();
        let body = Request::DoorStopScreen { id: device };
        self.store.update(cx, |store, cx| {
            store.request_result(body, cx, move |_, result, cx| {
                if let Err(err) = result {
                    _ = this.update(cx, |this, cx| {
                        this.error = Some(err.message);
                        cx.notify();
                    });
                }
            })
        });
        cx.notify();
    }

    fn share_pill(
        &self,
        at: usize,
        share: &DoorScreenShare,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let device = share.device.clone();
        let words = if share.is_controlled {
            format!("{} uses this screen", share.name)
        } else {
            format!("{} sees this screen", share.name)
        };
        let stop = buttons::main(SharedString::from(format!("screen-pill-stop-{device}")))
            .on_row()
            .label("Stop")
            .accessibility_label(format!("Stop sharing screen with {}", share.name))
            .debug_selector(move || format!("screen-pill-stop-{at}"))
            .on_click(cx.listener(move |this, _, _, cx| this.stop_screen(device.clone(), cx)));
        h_flex()
            .id(SharedString::from(format!("screen-pill-{at}")))
            .holds(words.clone())
            .occlude()
            .items_center()
            .gap_3()
            .pl_4()
            .pr_2()
            .py(px(6.))
            .rounded_full()
            .bg(p.background)
            .border_2()
            .border_color(p.danger)
            .child(
                div()
                    .id(SharedString::from(format!("screen-pill-label-{at}")))
                    .reads(words.clone())
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.foreground)
                    .child(super::super::selectable(words)),
            )
            .child(stop)
            .into_any_element()
    }

    fn answer(&mut self, allow: bool, code: String, cx: &mut Context<Self>) {
        (self.busy, self.error) = (Some(code.clone()), None);
        let this = cx.weak_entity();
        let body = Request::DoorAnswer {
            allow,
            code: code.clone(),
        };
        self.store.update(cx, |store, cx| {
            store.request_result(body, cx, move |_, result, cx| {
                _ = this.update(cx, |this, cx| {
                    // (Another one may ask by now.)
                    if this.busy.as_ref() != Some(&code) {
                        return;
                    }
                    this.busy = None;
                    this.error = result.err().map(|err| err.message);
                    cx.notify();
                });
            })
        });
        cx.notify();
    }
}

impl Render for AllowView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        let now = cx.background_executor().now();
        self.just_came.borrow_mut().next_frame(now);
        let over = div().absolute().inset_0();
        let asks = self.store.read(cx).machines.asks.clone();
        let shares = asks
            .as_ref()
            .map(|status| status.screen_shares.clone())
            .unwrap_or_default();
        let pills = (!shares.is_empty()).then(|| {
            let mut row = v_flex().items_center().gap_2();
            for (at, share) in shares.iter().enumerate() {
                row = row.child(self.share_pill(at, share, &p, cx));
            }
            row
        });
        let asking = asks.as_ref().and_then(|status| status.asking.as_ref());
        let is_on_page = crate::settings::shows(crate::settings::Section::Machines, cx);
        // (Under a dialog nobody sees it: it comes once that is gone, and is guarded from then on.)
        let is_covered =
            is_on_page || gpui_kit::component::WindowExt::has_active_dialog(window, cx);
        let (Some(status), Some(asking), false) = (&asks, asking, is_covered) else {
            return match pills {
                Some(pills) => over.child(
                    h_flex()
                        .justify_center()
                        .px(px(24.))
                        .pt(px(12.))
                        .child(pills),
                ),
                None => over,
            };
        };
        let is_busy = self.busy.as_ref() == Some(&asking.code);
        let button = |button: Button, label: &'static str, allow: bool| {
            let code = asking.code.clone();
            let pressed = cx.listener(move |this, pressed, _, cx| {
                if !ignores(&this.just_came, &code, pressed, cx) {
                    this.answer(allow, code.clone(), cx);
                }
            });
            (button.on_row().label(label).disabled(is_busy)).on_click(pressed)
        };
        let answers = [
            button(buttons::soft("allow-no"), "Don\u{2019}t Allow", false)
                .debug_selector(|| "allow-no".into()),
            button(buttons::main("allow-yes"), "Allow", true).debug_selector(|| "allow-yes".into()),
        ];
        let error = self.error.clone();
        let content = question(asking, status, answers, &p).children(error.map(|why| {
            let said = div().text_sm().text_color(p.danger).child(why.clone());
            said.id("allow-error").reads(why)
        }));
        let card = card(&self.just_came, &asking.code, content, &p);
        // (What is behind it takes no press through it.)
        let card = div().w(px(420.)).max_w_full().occlude().child(card);
        over.child(
            v_flex()
                .items_center()
                .gap_3()
                .px(px(24.))
                .pt(px(12.))
                .children(pills)
                .child(div().pt(px(12.)).child(card)),
        )
    }
}
