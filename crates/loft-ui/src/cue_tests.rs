// Changed for Aere Agents: new here.

use super::*;
use aere_cue::Seen;
use loft_protocol::{Snapshot, Thread, Turn};
use serde_json::{Value, json};

/// A chat as the engine sends it: its turns' states, what is under way in it, and what it asked.
fn chat(turns: &[&str], under_way: &[Value], requests: &[(&str, Option<&str>)]) -> ThreadModel {
    let thread: Thread = serde_json::from_value(json!({
        "id": "chat", "project_id": "p", "title": "t", "harness": "fake", "model": null,
        "interaction_mode": "ask", "cwd": "/", "status": "idle", "created_at_ms": 0, "updated_at_ms": 0,
    }))
    .unwrap();
    let turn = |(n, status): (usize, &&str)| {
        json!({
            "id": format!("turn{n}"), "thread_id": "chat", "ordinal": n, "status": status,
            "started_at_ms": 1_000, "ended_at_ms": (*status != "running").then_some(9_000),
        })
    };
    let turns: Vec<Turn> = (turns.iter().enumerate())
        .map(|t| serde_json::from_value(turn(t)).unwrap())
        .collect();
    let items = (under_way.iter().enumerate())
        .map(|(n, body)| {
            let item = json!({
                "id": format!("item{n}"), "thread_id": "chat", "turn_id": null, "ordinal": n,
                "status": "in_progress", "body": body, "updated_at_ms": 0,
            });
            serde_json::from_value(item).unwrap()
        })
        .collect();
    let requests = (requests.iter().enumerate())
        .map(|(n, (status, decision))| {
            let request = json!({
                "id": format!("request{n}"), "thread_id": "chat", "turn_id": null, "item_id": null,
                "kind": "tool_approval", "title": "", "detail": {}, "options": [], "status": status,
                "decision": decision, "opened_at_ms": 0,
            });
            serde_json::from_value(request).unwrap()
        })
        .collect();
    ThreadModel::from_snapshot(Snapshot::Thread {
        seq: 1,
        thread,
        turns,
        items,
        requests,
        queue: vec![],
        older: false,
        outline: vec![],
    })
    .unwrap()
}

fn tool(kind: &str) -> Value {
    json!({
        "kind": "tool_call", "tool": "x", "tool_kind": kind, "title": "x", "input": {}, "output": null,
        "is_error": false,
    })
}

fn job(model: &ThreadModel) -> Job {
    news(model, false, true, 0, 5_000).job
}

#[test]
fn he_does_what_the_agent_does() {
    let words = json!({"kind": "assistant_message", "text": "…"});
    let thought = json!({"kind": "reasoning", "text": "…"});
    for (under_way, doing, many) in [
        (vec![], Doing::Think, false),
        (vec![thought.clone()], Doing::Think, false),
        (vec![thought, words.clone()], Doing::Write, false),
        (vec![tool("file_change")], Doing::Write, false),
        (vec![tool("file_read")], Doing::Read, false),
        (vec![tool("command"), tool("search")], Doing::Read, true),
        (vec![tool("command")], Doing::Other, false),
    ] {
        let model = chat(&["completed", "running"], &under_way, &[]);
        assert_eq!(job(&model), Job::Work { doing, many }, "{under_way:?}");
    }
    // What was left open by a turn that is over is no work.
    assert_eq!(job(&chat(&["completed"], &[words], &[])), Job::Rest);
}

#[test]
fn a_question_comes_before_work_and_no_engine_before_all() {
    let model = chat(&["running"], &[tool("command")], &[("open", None)]);
    assert_eq!(job(&model), Job::Ask);
    assert_eq!(news(&model, false, false, 0, 0).job, Job::Away);
}

#[test]
fn he_is_told_how_a_turn_ended() {
    for (status, how, after) in [
        ("completed", Ended::Well, Job::Rest),
        ("interrupted", Ended::Stopped, Job::Rest),
        ("failed", Ended::Badly, Job::Stuck),
    ] {
        let told = news(&chat(&[status], &[], &[]), false, true, 0, 0);
        assert_eq!(told.ended, Some(("turn0".into(), how, 8.)));
        assert_eq!(told.job, after);
    }
    let running = news(&chat(&["running"], &[], &[]), false, true, 0, 0);
    assert_eq!(running.ended, None);
}

#[test]
fn he_is_out_of_ink_until_the_limit_resets() {
    let mut model = chat(&["failed"], &[], &[]);
    for (resets_at_ms, then) in [
        (None, Job::Spent),
        (Some(5_001), Job::Spent),
        (Some(5_000), Job::Rest),
    ] {
        model.thread.limit = Some(loft_protocol::LimitStop {
            resets_at_ms,
            resume: false,
        });
        assert_eq!(job(&model), then);
    }
}

/// The agent goes on without what its reviewer held back.
#[test]
fn he_works_on_beside_a_step_held_back() {
    let with = |status, held: bool| {
        let mut model = chat(&[status], &[], &[("open", None)]);
        if held {
            model.requests[0].detail = json!({ loft_protocol::HELD: {} });
        }
        job(&model)
    };
    assert_eq!(with("running", false), Job::Ask);
    assert!(matches!(with("running", true), Job::Work { .. }));
    assert_eq!(with("completed", true), Job::Ask);
}

#[test]
fn the_last_answer_is_a_yes_or_a_no() {
    let answer =
        |requests: &[_]| news(&chat(&["running"], &[], requests), false, true, 0, 0).answer;
    let (yes, no) = (Some("allow_once"), Some("deny"));
    assert_eq!(answer(&[("open", None)]), None);
    assert_eq!(
        answer(&[("resolved", yes)]),
        Some(("request0".into(), true))
    );
    assert_eq!(
        answer(&[("resolved", yes), ("resolved", no), ("open", None)]),
        Some(("request1".into(), false))
    );
    let stop = Some("deny_and_stop");
    assert_eq!(
        answer(&[("resolved", stop)]),
        Some(("request0".into(), false))
    );
    // One that ran out was answered by nobody.
    assert_eq!(answer(&[("expired", None)]), None);
}

#[test]
fn loop_frame_key_quantizes_and_distinguishes_poses() {
    let base = Seen {
        eyes: at(-0.4, -0.1),
        lids: 1.,
        written: 0.5,
        lean: 0.0,
        dots: [0.0, 0.5, 1.0],
    };
    let same = Seen {
        eyes: at(-0.401, -0.099),
        lids: 0.9,
        written: 0.501,
        lean: 0.02,
        dots: [0.01, 0.502, 0.99],
    };
    assert_eq!(SeenKey::of(base), SeenKey::of(same));

    let blinked = Seen { lids: 0., ..base };
    assert_ne!(SeenKey::of(base), SeenKey::of(blinked));

    let moved_dots = Seen {
        dots: [0.5, 0.5, 1.0],
        ..base
    };
    assert_ne!(SeenKey::of(base), SeenKey::of(moved_dots));
}

#[test]
fn transition_cadence_caps_automatic_frames_at_30hz() {
    assert!((FRAME - 1. / 30.).abs() < 1e-9);
    assert!((AMBIENT_FRAME - 1. / 12.).abs() < 1e-9);
    const {
        assert!(INTERACTIVE_FRAME < FRAME);
        assert!(FRAME < AMBIENT_FRAME);
        assert!(AMBIENT_FRAME < LOOP);
        assert!(LOOP < STILL);
    }
}

#[test]
fn cached_production_frame_preserves_reduce_motion_crossfade_source() {
    let old_pic = Picture {
        x: 12,
        y: -8,
        width: 2,
        height: 2,
        bgra: vec![
            10, 20, 30, 255, 40, 50, 60, 255, 70, 80, 90, 255, 100, 110, 120, 255,
        ],
    };
    let image = image_of(&old_pic).expect("valid 2x2 BGRA picture");
    assert_eq!(
        picture_of((old_pic.x, old_pic.y), &image),
        Some(old_pic.clone())
    );

    let seat = Seat {
        x: 54.,
        edge: 200.,
        left: 0.,
        right: 400.,
        scale: SCALE,
        top: 0.,
        field: (0., 600.),
    };
    let key = FrameKey {
        main: SeenKey::of(Seen::default()),
        mates: None,
    };
    // Production cached frames intentionally leave `picture: None` and rely on
    // `Drawn::snapshot()` reconstructing the previous `Picture` from `RenderImage`.
    let drawn = Drawn {
        at: 1.0,
        inks: Inks {
            ink: [0., 0., 0.],
            paper: [1., 1., 1.],
            red: [1., 0., 0.],
            pixels: 2.,
        },
        seat,
        status: (Job::Rest, Face::default(), false),
        reduced: false,
        origin: (old_pic.x, old_pic.y),
        cached: Some(key),
        picture: None,
        image: Some(image),
    };
    let recovered = drawn.snapshot().expect("reconstructed from RenderImage");
    assert_eq!(recovered, old_pic);

    let new_pic = Picture {
        bgra: vec![200u8; old_pic.bgra.len()],
        ..old_pic.clone()
    };
    let blended = new_pic.fading_from(&recovered, 0.5);
    assert_ne!(blended, recovered);
    assert_ne!(blended, new_pic);
}

#[cfg(feature = "test-support")]
mod window_cache_tests {
    use super::*;
    use gpui_kit::{AppContext as _, Entity, ParentElement as _, div};

    struct Host {
        cue: Entity<CueView>,
        visible: bool,
        news: News,
    }

    impl Host {
        fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
            let p = Palette::of(cx);
            let cue = cx.new(|cx| CueView::new(&p, window, cx));
            Self {
                cue,
                visible: true,
                news: News {
                    chat: "c1".into(),
                    is_new: false,
                    job: Job::Work {
                        doing: Doing::Think,
                        many: false,
                    },
                    ..News::default()
                },
            }
        }
    }

    impl Render for Host {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let p = Palette::of(cx);
            div()
                .relative()
                .w(px(600.))
                .h(px(400.))
                .child(
                    div()
                        .mt(px(220.))
                        .w(px(400.))
                        .child(self.cue.read(cx).edge()),
                )
                .children(self.visible.then(|| {
                    let news = self.news.clone();
                    self.cue
                        .update(cx, |cue, cx| cue.tell(&news, true, false, &p, cx));
                    self.cue.clone()
                }))
        }
    }

    fn draws(vcx: &mut gpui::VisualTestContext) {
        vcx.run_until_parked();
        vcx.update(|window, _| window.refresh());
        vcx.run_until_parked();
    }

    fn plays(vcx: &mut gpui::VisualTestContext, ms: u64) {
        for _ in 0..ms / 50 {
            vcx.executor().advance_clock(Duration::from_millis(50));
            draws(vcx);
        }
    }

    #[gpui::test]
    fn hiding_and_reopening_cue_evicts_and_rebuilds_loop_cache(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let (host, vcx) = cx.add_window_view(|window, cx| Host::new(window, cx));
        let cue = host.read_with(vcx, |h, _| h.cue.clone());
        vcx.update(|window, _| window.activate_window());
        draws(vcx);
        plays(vcx, 2_500);

        cue.read_with(vcx, |cue, _| {
            assert!(
                !cue.cache.is_empty(),
                "expected loop frames cached while thinking"
            );
            let drawn = cue.drawn.as_ref().expect("drawn while visible");
            assert!(drawn.cached.is_some());
            assert!(drawn.picture.is_none());
        });

        // Omitting Cue from the tree (as when a chat is put away) drops its
        // DetachGuard at frame end and evicts every cached Metal atlas image.
        host.update(vcx, |h, cx| {
            h.visible = false;
            cx.notify();
        });
        draws(vcx);
        cue.read_with(vcx, |cue, _| {
            assert!(cue.cache.is_empty(), "cache must clear when hidden");
            assert!(cue.drawn.is_none(), "active frame must clear when hidden");
        });

        // Reopening restores rendering and repopulates the loop cache cleanly.
        host.update(vcx, |h, cx| {
            h.visible = true;
            cx.notify();
        });
        draws(vcx);
        plays(vcx, 1_500);
        cue.read_with(vcx, |cue, _| {
            assert!(cue.drawn.is_some(), "reopened cue must render");
            assert!(
                !cue.cache.is_empty(),
                "reopened cue must repopulate loop cache"
            );
        });
    }

    #[gpui::test]
    fn enabling_reduce_motion_mid_loop_crossfades_from_cached_frame(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let (host, vcx) = cx.add_window_view(|window, cx| Host::new(window, cx));
        let cue = host.read_with(vcx, |h, _| h.cue.clone());
        vcx.update(|window, _| window.activate_window());
        draws(vcx);
        plays(vcx, 2_500);

        cue.read_with(vcx, |cue, _| {
            let drawn = cue.drawn.as_ref().expect("drawn in loop");
            assert!(drawn.cached.is_some());
            assert!(drawn.picture.is_none());
        });

        vcx.update(|_, cx| cx.set_reduce_motion(true));
        host.update(vcx, |h, cx| {
            h.news.job = Job::Ask;
            cx.notify();
        });
        draws(vcx);

        cue.read_with(vcx, |cue, _| {
            assert!(
                cue.old.is_some(),
                "toggling Reduce Motion mid-loop must start crossfade from cached frame"
            );
            assert!(
                cue.cache.is_empty(),
                "loop cache must clear when Reduce Motion turns on"
            );
        });
    }

    #[gpui::test]
    fn inactive_window_pauses_cue_wake_and_activation_resumes(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let (host, vcx) = cx.add_window_view(|window, cx| {
            let mut host = Host::new(window, cx);
            host.news.job = Job::Rest;
            host
        });
        let cue = host.read_with(vcx, |h, _| h.cue.clone());
        draws(vcx);

        // Window starts inactive: Cue must not arm any autonomous wake timer
        // for Fidgets/Dozes, and even a forced redraw after 15s must not step
        // or re-rasterize Cue while status is unchanged.
        let (rest_state, rest_pic) = cue.read_with(vcx, |cue, _| {
            assert!(
                !cue.has_wake(),
                "inactive window must not arm Cue wake timer"
            );
            (
                (cue.stepped, cue.drawn.as_ref().map(|d| d.at)),
                cue.drawn.as_ref().and_then(Drawn::snapshot),
            )
        });
        vcx.executor().advance_clock(Duration::from_secs(15));
        draws(vcx);
        cue.read_with(vcx, |cue, _| {
            assert!(!cue.has_wake());
            assert_eq!(cue.perch.play.act(), None);
            assert_eq!(
                (cue.stepped, cue.drawn.as_ref().map(|d| d.at)),
                rest_state,
                "forced inactive redraw with unchanged status must not step or redraw Cue"
            );
        });

        // A static status update while inactive must still paint the new pose
        // without stepping animations or arming a wake timer.
        host.update(vcx, |h, cx| {
            h.news.job = Job::Ask;
            cx.notify();
        });
        draws(vcx);
        let ask_state = cue.read_with(vcx, |cue, _| {
            assert!(!cue.has_wake(), "inactive status update must not arm wake");
            assert_eq!(cue.stepped, rest_state.0, "inactive update must not step");
            let drawn = cue.drawn.as_ref().expect("drawn after status update");
            assert_eq!(drawn.status.0, Job::Ask);
            assert_eq!(drawn.status.1.mark, Some(aere_cue::Mark::Bang));
            assert_ne!(
                drawn.snapshot(),
                rest_pic,
                "static status change must paint"
            );
            (cue.stepped, Some(drawn.at))
        });

        // Another forced redraw while still inactive must stay frozen.
        vcx.executor().advance_clock(Duration::from_secs(15));
        draws(vcx);
        cue.read_with(vcx, |cue, _| {
            assert!(!cue.has_wake());
            assert_eq!(
                (cue.stepped, cue.drawn.as_ref().map(|d| d.at)),
                ask_state,
                "subsequent forced inactive redraw must not step or redraw Cue"
            );
        });

        // Activating the window resumes Cue automatically without a manual notify.
        vcx.update(|window, _| window.activate_window());
        vcx.run_until_parked();
        cue.read_with(vcx, |cue, _| {
            assert!(cue.has_wake(), "activating window must arm Cue wake timer");
        });

        // Deactivating immediately cancels the armed wake timer, and a forced
        // redraw while unfocused does not advance animation.
        vcx.deactivate_window();
        vcx.run_until_parked();
        let after_deactivate = cue.read_with(vcx, |cue, _| {
            assert!(
                !cue.has_wake(),
                "deactivating window must cancel Cue wake timer"
            );
            (cue.stepped, cue.drawn.as_ref().map(|d| d.at))
        });
        vcx.executor().advance_clock(Duration::from_secs(15));
        draws(vcx);
        cue.read_with(vcx, |cue, _| {
            assert!(!cue.has_wake());
            assert_eq!(
                (cue.stepped, cue.drawn.as_ref().map(|d| d.at)),
                after_deactivate,
                "deactivated window must not step or redraw Cue on forced refresh"
            );
        });
    }

    #[gpui::test]
    fn turns_page_uses_ambient_cadence_while_pointer_stays_interactive(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        let (host, vcx) = cx.add_window_view(|window, cx| {
            let mut host = Host::new(window, cx);
            host.news.job = Job::Work {
                doing: Doing::Write,
                many: false,
            };
            host
        });
        let cue = host.read_with(vcx, |h, _| h.cue.clone());
        vcx.update(|window, _| window.activate_window());
        draws(vcx);

        // Settle the initial rise, then step until TurnsPage triggers (~5.2s).
        plays(vcx, 2_000);
        let mut saw_turns_page = false;
        for _ in 0..100 {
            vcx.executor().advance_clock(Duration::from_millis(80));
            draws(vcx);
            let is_turning = cue.read_with(vcx, |cue, cx| {
                if cue.perch.play.act() == Some(aere_cue::Act::TurnsPage) {
                    let now = cue.now(cx);
                    assert_eq!(
                        cue.wake_interval(now, false),
                        Some(AMBIENT_FRAME),
                        "TurnsPage must step at 12 Hz ambient cadence"
                    );
                    assert_eq!(
                        cue.wake_interval(now, true),
                        Some(STILL),
                        "Reduce Motion cadence must remain intact during TurnsPage"
                    );
                    true
                } else {
                    false
                }
            });
            if is_turning {
                saw_turns_page = true;
                break;
            }
        }
        assert!(saw_turns_page, "expected TurnsPage while writing");

        // Direct pointer interaction keeps full interactive cadence (30 Hz hover/touch,
        // 60 Hz grab/hold).
        let on = cue.read_with(vcx, |cue, _| cue.seen().0);
        cue.update(vcx, |cue, cx| {
            let near = at(f32::from(on.x), f32::from(on.y));
            cue.moved(near, false, true, cx);
            assert!(cue.was_near);
            assert_eq!(
                cue.wake_interval(cue.now(cx), false),
                Some(FRAME),
                "hover chase must stay at 30 Hz"
            );
            assert!(cue.down(near, cx));
            assert_eq!(
                cue.wake_interval(cue.now(cx), false),
                Some(INTERACTIVE_FRAME),
                "grabbed Cue must stay at 60 Hz"
            );
            cue.up(cx);
        });
    }

    #[gpui::test]
    fn inactive_work_to_work_update_during_debounce_applies_static_pose(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        let (host, vcx) = cx.add_window_view(|window, cx| {
            let mut host = Host::new(window, cx);
            host.news.job = Job::Work {
                doing: Doing::Think,
                many: false,
            };
            host
        });
        let cue = host.read_with(vcx, |h, _| h.cue.clone());
        draws(vcx);

        let (think_stepped, think_pic) = cue.read_with(vcx, |cue, _| {
            assert!(!cue.has_wake());
            let drawn = cue.drawn.as_ref().expect("drawn while thinking");
            assert_eq!(
                drawn.status.0,
                Job::Work {
                    doing: Doing::Think,
                    many: false,
                }
            );
            assert!(drawn.status.1.thinks);
            (cue.stepped, drawn.snapshot())
        });

        // Within the 1.2 s DOES debounce window, switch directly from Think to Write
        // while the window remains inactive.
        vcx.executor().advance_clock(Duration::from_millis(200));
        host.update(vcx, |h, cx| {
            h.news.job = Job::Work {
                doing: Doing::Write,
                many: false,
            };
            cx.notify();
        });
        draws(vcx);

        let write_state = cue.read_with(vcx, |cue, _| {
            assert!(!cue.has_wake(), "inactive work switch must not arm wake");
            assert_eq!(cue.stepped, think_stepped, "inactive switch must not step");
            assert!(
                !cue.perch.has_pending_job(),
                "inactive snap must apply pending work job immediately"
            );
            let drawn = cue.drawn.as_ref().expect("drawn after write switch");
            assert_eq!(
                drawn.status.0,
                Job::Work {
                    doing: Doing::Write,
                    many: false,
                }
            );
            assert!(drawn.status.1.words);
            assert_ne!(
                drawn.snapshot(),
                think_pic,
                "inactive work-to-work switch must render the new static pose"
            );
            (cue.stepped, Some(drawn.at))
        });

        // Subsequent forced inactive redraw stays frozen with no ambient stepping.
        vcx.executor().advance_clock(Duration::from_secs(5));
        draws(vcx);
        cue.read_with(vcx, |cue, _| {
            assert!(!cue.has_wake());
            assert_eq!(
                (cue.stepped, cue.drawn.as_ref().map(|d| d.at)),
                write_state,
                "subsequent forced inactive redraw must stay frozen"
            );
        });
    }
}
