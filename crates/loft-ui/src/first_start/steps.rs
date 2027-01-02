// Changed for Aere Agents: new here.
//! Thin GPUI view layer for the four onboarding steps, painting pure-ink
//! pieces from `aere_ink::onboarding` with zero red lines and full
//! screen-reader labels.

use super::FirstStart;
use crate::agent_setup::{self, AgentCard};
use crate::buttons;
use crate::ink;
use crate::reader::{self, Says as _};
use crate::theme::Palette;
use aere_cue::{OnboardingStep, leaf_name, selected_folder_path};
use aere_ink::{RingLook, onboarding_pocket, onboarding_ring};
use gpui_kit::assets::IconName;
use gpui_kit::component::{Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, Context, Entity, FontWeight, InteractiveElement as _,
    IntoElement, ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _,
    Window, div, ease_out_quint, prelude::FluentBuilder as _, px, relative,
};
use loft_protocol::{AgentAction, AgentStep, HarnessId, HarnessStatus};
use web_time::Duration;

struct NodeSpec {
    ix: usize,
    id: HarnessId,
    said: String,
    look: RingLook,
    is_focused: bool,
    reduced: bool,
    action: AnyElement,
}

/// Dotted paper backdrop painted from `aere_ink::dots`.
pub(super) fn dotted_paper(p: &Palette) -> AnyElement {
    let dot = p.border.opacity(if p.dark { 0.72 } else { 0.9 });
    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .overflow_hidden()
        .child(ink::drawn(move |bounds, window, cx| {
            let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
            for placed in aere_ink::dots(w, h) {
                ink::place(bounds.origin, &placed, dot, window, cx);
            }
        }))
        .into_any_element()
}

fn paint_ring(look: RingLook, p: &Palette) -> AnyElement {
    let (paper, stroke) = (p.background, p.foreground);
    ink::drawn(move |bounds, window, cx| {
        let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
        if let Some((fill, outline)) = onboarding_ring(w, h, look) {
            if let Some(fill) = fill {
                ink::place(bounds.origin, &fill, paper, window, cx);
            }
            ink::place(bounds.origin, &outline, stroke, window, cx);
        }
    })
    .into_any_element()
}

fn paint_pocket(picked: bool, p: &Palette) -> AnyElement {
    let (paper, stroke) = (p.background, p.foreground);
    ink::drawn(move |bounds, window, cx| {
        let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
        if let Some((fill, outline)) = onboarding_pocket(w, h, picked) {
            ink::place(bounds.origin, &fill, paper, window, cx);
            ink::place(bounds.origin, &outline, stroke, window, cx);
        }
    })
    .into_any_element()
}

fn progress_bar(share: f32, p: &Palette) -> AnyElement {
    let fill = div()
        .h_full()
        .rounded_full()
        .bg(p.foreground)
        .w(relative(share.clamp(0.08, 1.0)));
    div()
        .w(px(62.))
        .h(px(4.))
        .rounded_full()
        .bg(p.border)
        .overflow_hidden()
        .child(fill)
        .into_any_element()
}

/// Smooth rise + fade entrance; instant and timer-free under Reduce Motion.
fn enter(
    id: SharedString,
    delay_ms: u64,
    rise: f32,
    reduced: bool,
    content: AnyElement,
) -> AnyElement {
    if reduced {
        return content;
    }
    let total_ms = 300 + delay_ms;
    let lead = (delay_ms as f32) / (total_ms as f32);
    let anim = Animation::new(Duration::from_millis(total_ms)).with_easing(ease_out_quint());
    div()
        .relative()
        .child(content)
        .with_animation(id, anim, move |d, along| {
            let progress = if lead <= 0. {
                along
            } else {
                ((along - lead) / (1. - lead)).clamp(0., 1.)
            };
            d.opacity(progress).top(px(rise * (1. - progress)))
        })
        .into_any_element()
}

impl FirstStart {
    pub(super) fn render_hello(
        &self,
        reduced: bool,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let edge = self.cue.read(cx).edge();
        let begin = buttons::main("first-start-begin")
            .label("Begin")
            .debug_selector(|| "first-start-begin".into())
            .on_click(cx.listener(|this, _, _, cx| this.go_to(OnboardingStep::Agents, cx)));
        let title = ink::title(52.)
            .text_color(p.foreground)
            .child(reader::title("Aere"));
        let action = enter(
            "first-start-hello-cta".into(),
            120,
            10.,
            reduced,
            begin.into_any_element(),
        );
        v_flex()
            .w_full()
            .max_w(px(460.))
            .items_center()
            .child(title)
            .child(div().h(px(crate::cue::NEW_ROOM + 26.)))
            .child(edge)
            .child(div().pt(px(28.)).child(action))
            .into_any_element()
    }

    pub(super) fn render_agents(
        &mut self,
        reduced: bool,
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.sync_cards(cx);
        let store = self.store.read(cx);
        let selected = self.selected_agent(store);
        let can_continue = selected.is_some();
        let edge = self.cue.read(cx).edge();

        let mut nodes = Vec::with_capacity(self.cards.len());
        let mut drawers: Vec<(SharedString, AnyElement)> = Vec::new();
        let cards: Vec<Entity<AgentCard>> = self.cards.iter().map(|(c, _)| c.clone()).collect();

        for (ix, card) in cards.into_iter().enumerate() {
            let id = card.read(cx).agent().clone();
            let status = self.store.read(cx).harness_status.get(&id).cloned();
            let step = self.store.read(cx).agent_step(&id).cloned();
            let is_ready = status
                .as_ref()
                .is_some_and(|status| agent_setup::is_ready(status, &id));
            let is_chosen = selected.as_ref() == Some(&id);
            let is_focused = self.focused_agent.as_ref() == Some(&id);
            let said = card.read(cx).said(status.as_ref(), step.as_ref(), cx);
            let action = card.update(cx, |card, cx| {
                render_agent_action(card, status.as_ref(), step.as_ref(), p, cx)
            });
            if let Some((what, below)) =
                card.update(cx, |card, cx| card.below(step.as_ref(), p, window, cx))
            {
                let key = SharedString::from(format!("drawer-{}-{what}", id.as_str()));
                drawers.push((key, below));
            }
            let look = match (is_ready, is_chosen) {
                (false, _) => RingLook::Pending,
                (true, true) => RingLook::Chosen,
                (true, false) => RingLook::Ready,
            };
            let node = self.render_agent_node(
                NodeSpec {
                    ix,
                    id,
                    said,
                    look,
                    is_focused,
                    reduced,
                    action,
                },
                p,
                cx,
            );
            nodes.push(node);
        }

        let title = ink::title(38.)
            .text_color(p.foreground)
            .child(reader::title("Your agents"));
        let ring_row = h_flex()
            .w_full()
            .flex_wrap()
            .justify_center()
            .gap(px(28.))
            .children(nodes);
        let drawer_stack = (!drawers.is_empty()).then(|| {
            v_flex()
                .w_full()
                .max_w(px(460.))
                .gap_3()
                .pt_2()
                .children(drawers.into_iter().map(|(id, content)| {
                    let sheet = v_flex()
                        .relative()
                        .w_full()
                        .p_4()
                        .child(ink::sheet(p.foreground, p))
                        .child(content);
                    agent_setup::opens_with(id, reduced, sheet.into_any_element())
                }))
        });
        let foot = h_flex().pt_6().gap_2().items_center().child(
            buttons::main("first-start-continue")
                .label("Continue")
                .disabled(!can_continue)
                .debug_selector(|| "first-start-continue".into())
                .on_click(cx.listener(|this, _, _, cx| this.go_to(OnboardingStep::Folder, cx))),
        );
        v_flex()
            .w_full()
            .max_w(px(720.))
            .items_center()
            .child(title)
            .child(div().h(px(crate::cue::NEW_ROOM + 12.)))
            .child(div().w_full().max_w(px(560.)).child(edge))
            .child(div().pt_5().w_full().child(ring_row))
            .children(drawer_stack)
            .child(foot)
            .into_any_element()
    }

    fn render_agent_node(&self, spec: NodeSpec, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let NodeSpec {
            ix,
            id,
            said,
            look,
            is_focused,
            reduced,
            action,
        } = spec;
        let name = agent_setup::agent_name(&id);
        let is_ready = look != RingLook::Pending;
        let is_chosen = look == RingLook::Chosen;
        let badge = is_ready.then(|| {
            div()
                .absolute()
                .right(px(2.))
                .bottom(px(2.))
                .size(px(24.))
                .rounded_full()
                .bg(p.foreground)
                .flex()
                .items_center()
                .justify_center()
                .child(Icon::new(IconName::Check).xsmall().text_color(p.background))
        });
        let hover_id = id.clone();
        let ring_id = SharedString::from(format!("first-start-ring-{}", id.as_str()));
        let ring_base = div()
            .id(ring_id)
            .relative()
            .size(px(96.))
            .flex()
            .items_center()
            .justify_center()
            .when(is_focused && !reduced, |d| d.mt(px(-4.)).mb(px(4.)))
            .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                this.hover_agent(&hover_id, *over, cx);
            }))
            .child(paint_ring(look, p))
            .child(
                div()
                    .when(!is_ready, |d| d.opacity(0.75))
                    .child(crate::brand::agent_logo(id.as_str(), px(30.), p)),
            )
            .children(badge);
        let ring = if is_ready {
            let pick_id = id.clone();
            let sel = SharedString::from(format!("first-start-ring-{}", id.as_str()));
            ring_base
                .cursor_pointer()
                .says(format!("Use {name}"))
                .picked(is_chosen)
                .debug_selector(move || sel.into())
                .on_click(cx.listener(move |this, _, _, cx| this.pick_agent(pick_id.clone(), cx)))
                .into_any_element()
        } else {
            ring_base.into_any_element()
        };
        let node = v_flex()
            .id(SharedString::from(format!(
                "first-start-agent-{}",
                id.as_str()
            )))
            .holds(said)
            .w(px(146.))
            .items_center()
            .gap_2()
            .child(ring)
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.foreground)
                    .child(name),
            )
            .child(
                v_flex()
                    .min_h(px(34.))
                    .items_center()
                    .justify_center()
                    .child(action),
            );
        enter(
            SharedString::from(format!("first-start-node-{}", id.as_str())),
            60 + (ix as u64) * 70,
            12.,
            reduced,
            node.into_any_element(),
        )
    }

    pub(super) fn render_folder(
        &self,
        reduced: bool,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let store = self.store.read(cx);
        let launching = self.is_launching();
        let can_start = self.selected_agent(store).is_some() && !launching;
        let selected = selected_folder_path(&self.folder_pick, &self.recent_folders);
        let edge = self.cue.read(cx).edge();
        let has_machines = !crate::host::IS_WEB && store.remote().is_none();

        let chips = self.recent_folders.iter().enumerate().map(|(ix, folder)| {
            let is_selected = selected == Some(folder.path.as_str());
            let path = folder.path.clone();
            let chip_id = SharedString::from(format!("first-start-folder-{ix}"));
            let sel = chip_id.clone();
            let from_icon = folder
                .from
                .as_ref()
                .map(|agent| crate::brand::agent_logo(agent.as_str(), px(13.), p));
            h_flex()
                .id(chip_id)
                .h(px(36.))
                .px_3()
                .gap_1p5()
                .items_center()
                .rounded_full()
                .border_1()
                .border_color(p.foreground)
                .when(!launching, |d| d.cursor_pointer())
                .when(launching, |d| d.opacity(0.6))
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .when(is_selected, |d| d.bg(p.foreground).text_color(p.background))
                .when(!is_selected, |d| {
                    d.bg(p.page)
                        .text_color(p.foreground)
                        .when(!launching, |d| d.hover(|d| d.bg(p.hover)))
                })
                .says(format!("Folder {}", folder.name))
                .picked(is_selected)
                .debug_selector(move || sel.into())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.pick_recent_folder(path.clone(), cx);
                }))
                .child(Icon::new(IconName::Folder).small())
                .child(folder.name.clone())
                .children(from_icon.map(|ico| {
                    div()
                        .when(is_selected, |d| {
                            d.size(px(18.))
                                .rounded_full()
                                .bg(p.background)
                                .flex()
                                .items_center()
                                .justify_center()
                        })
                        .when(!is_selected, |d| d.opacity(0.75))
                        .child(ico)
                }))
                .into_any_element()
        });

        let choose = h_flex()
            .id("first-start-choose-folder")
            .h(px(36.))
            .px_3()
            .gap_1p5()
            .items_center()
            .rounded_full()
            .border_1()
            .border_dashed()
            .border_color(p.foreground)
            .bg(p.background)
            .text_color(p.foreground)
            .when(!launching, |d| d.cursor_pointer().hover(|d| d.bg(p.hover)))
            .when(launching, |d| d.opacity(0.6))
            .text_sm()
            .font_weight(FontWeight::SEMIBOLD)
            .says("Choose folder")
            .debug_selector(|| "first-start-choose-folder".into())
            .on_click(cx.listener(|this, _, window, cx| this.open_folder_picker(window, cx)))
            .child(Icon::new(IconName::Folder).small())
            .child("Choose\u{2026}");

        let pocket = h_flex()
            .relative()
            .w_full()
            .max_w(px(540.))
            .min_h(px(116.))
            .px_5()
            .py_4()
            .flex_wrap()
            .items_center()
            .justify_center()
            .gap_2p5()
            .child(paint_pocket(selected.is_some(), p))
            .children(chips)
            .child(choose);

        let machines = has_machines.then(|| {
            let store = self.store.clone();
            let label = match crate::host::is_mac() {
                true => "iPhone \u{00b7} Mac",
                false => "iPhone \u{00b7} Devices",
            };
            buttons::bare("first-start-machines")
                .icon(IconName::MonitorSmartphone)
                .label(label)
                .disabled(launching)
                .accessibility_label("Connect an iPhone or another computer")
                .on_click(move |_, _, cx| {
                    crate::settings::open(
                        store.clone(),
                        Some(crate::settings::Section::Machines),
                        cx,
                    )
                })
        });

        let error_line = self.launch_error().map(|message| {
            div()
                .pt_3()
                .text_sm()
                .text_color(p.danger)
                .debug_selector(|| "first-start-launch-error".into())
                .child(reader::line(
                    "first-start-launch-error-text",
                    message.to_owned(),
                ))
        });

        let title = ink::title(38.)
            .text_color(p.foreground)
            .child(reader::title("Your folder"));
        let pocket = enter(
            "first-start-folder-pocket".into(),
            60,
            10.,
            reduced,
            pocket.into_any_element(),
        );
        let foot = h_flex()
            .pt_6()
            .gap_2()
            .items_center()
            .child(
                buttons::bare("first-start-back")
                    .label("Back")
                    .disabled(launching)
                    .on_click(cx.listener(|this, _, _, cx| this.go_to(OnboardingStep::Agents, cx))),
            )
            .child(
                buttons::bare("first-start-skip")
                    .label("Skip")
                    .disabled(!can_start)
                    .debug_selector(|| "first-start-skip".into())
                    .on_click(cx.listener(|this, _, _, cx| this.skip_folder_and_launch(cx))),
            )
            .child(
                buttons::main("first-start")
                    .label(if launching {
                        "Starting\u{2026}"
                    } else {
                        "Start"
                    })
                    .disabled(!can_start)
                    .debug_selector(|| "first-start".into())
                    .on_click(cx.listener(|this, _, _, cx| this.begin_launch(cx))),
            );

        v_flex()
            .w_full()
            .max_w(px(560.))
            .items_center()
            .child(title)
            .child(div().h(px(crate::cue::NEW_ROOM + 12.)))
            .child(edge)
            .child(div().pt_4().w_full().flex().justify_center().child(pocket))
            .children(machines.map(|btn| div().pt_3().child(btn)))
            .children(error_line)
            .child(foot)
            .into_any_element()
    }

    pub(super) fn render_launch(
        &self,
        reduced: bool,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let store = self.store.read(cx);
        let agent = self
            .selected_agent(store)
            .unwrap_or_else(|| HarnessId(HarnessId::CLAUDE.into()));
        let agent_name = agent_setup::agent_name(&agent);
        let folder_name =
            selected_folder_path(&self.folder_pick, &self.recent_folders).map(leaf_name);
        let heading = folder_name.clone().unwrap_or_else(|| "New chat".to_owned());
        let edge = self.cue.read(cx).edge();

        let chip = |icon: AnyElement, label: String| {
            h_flex()
                .h(px(28.))
                .px_2p5()
                .gap_1p5()
                .items_center()
                .rounded(px(8.))
                .bg(p.muted)
                .border_1()
                .border_color(p.border)
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.foreground)
                .child(icon)
                .child(label)
        };
        let folder_chip = folder_name.map(|name| {
            chip(
                Icon::new(IconName::Folder).xsmall().into_any_element(),
                name,
            )
        });
        let composer = v_flex()
            .relative()
            .w_full()
            .p_4()
            .gap_3()
            .child(ink::sheet(p.foreground, p))
            .child(
                div()
                    .text_sm()
                    .text_color(p.muted_foreground)
                    .child(format!("Ask {agent_name}\u{2026}")),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(chip(
                        crate::brand::agent_logo(agent.as_str(), px(14.), p),
                        agent_name.to_owned(),
                    ))
                    .children(folder_chip)
                    .child(div().flex_1())
                    .child(
                        div()
                            .size(px(30.))
                            .rounded_full()
                            .bg(p.foreground)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                Icon::new(IconName::ArrowUp)
                                    .small()
                                    .text_color(p.background),
                            ),
                    ),
            );
        let composer = enter(
            "first-start-launch-composer".into(),
            0,
            16.,
            reduced,
            composer.into_any_element(),
        );
        v_flex()
            .w_full()
            .max_w(px(580.))
            .items_center()
            .debug_selector(|| "first-start-launch".into())
            .child(
                ink::title(34.)
                    .text_color(p.foreground)
                    .child(reader::title(heading)),
            )
            .child(div().h(px(crate::cue::NEW_ROOM)))
            .child(edge)
            .child(composer)
            .into_any_element()
    }
}

/// Compact 1-click setup / sign-in / progress action rendered under each spatial ink ring.
fn render_agent_action(
    card: &AgentCard,
    status: Option<&HarnessStatus>,
    step: Option<&AgentStep>,
    p: &Palette,
    cx: &mut Context<AgentCard>,
) -> AnyElement {
    let quiet = |words: &'static str| {
        div()
            .text_xs()
            .text_color(p.muted_foreground)
            .child(words)
            .into_any_element()
    };
    let spinner = || {
        crate::spinner::Spinner::new()
            .small()
            .color(p.muted_foreground)
    };
    let again = |label, of_signing_in| match step {
        Some(AgentStep::Failed { signing_in, .. }) if *signing_in == of_signing_in => "Try again",
        _ => label,
    };
    match (step, status) {
        (Some(AgentStep::Choosing { .. }), _) => card.cancel(cx).into_any_element(),
        (Some(AgentStep::SigningOut), _) => spinner().into_any_element(),
        (Some(AgentStep::SigningIn { .. }), _) => h_flex()
            .gap_1p5()
            .items_center()
            .child(spinner())
            .child(card.cancel(cx))
            .into_any_element(),
        (Some(step), _) if step.is_busy() => v_flex()
            .gap_1p5()
            .items_center()
            .child(progress_bar(agent_setup::share(step), p))
            .child(card.cancel(cx))
            .into_any_element(),
        (_, None) => spinner().into_any_element(),
        (_, Some(status)) if !status.installed => {
            if !status.can_be_set_up || crate::host::IS_WEB {
                return quiet("Not installed");
            }
            let does = card.does(|s, a, cx| s.agent_action(a, AgentAction::SetUp, cx), cx);
            card.flat("agent-set-up", again("Set up", false), cx)
                .on_click(does)
                .into_any_element()
        }
        (_, Some(status)) => {
            if agent_setup::is_ready(status, card.agent()) {
                return div().into_any_element();
            }
            let auth = status.auth.clone().filter(|_| !crate::host::IS_WEB);
            let sign_in = auth.and_then(|auth| {
                let command = auth.login_command.filter(|_| !auth.in_app);
                if !auth.in_app && command.is_none() {
                    return None;
                }
                let does = card.does(
                    move |store, agent, cx| match &command {
                        Some(command) => {
                            store.run_login_command(agent.clone(), command.clone(), cx)
                        }
                        None => store.sign_in_to(agent, cx),
                    },
                    cx,
                );
                let label = again("Sign in", true);
                Some(card.flat("agent-sign-in", label, cx).on_click(does))
            });
            let sign_in = match sign_in {
                Some(button) => button.into_any_element(),
                None => quiet("Not signed in"),
            };
            v_flex()
                .gap_1()
                .items_center()
                .child(sign_in)
                .children(card.own_key_button(cx))
                .into_any_element()
        }
    }
}
