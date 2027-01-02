// Changed for Aere Agents: new here.

use super::*;

#[test]
fn peek_loop_key_quantizes_into_forty_canonical_buckets() {
    assert_eq!(PEEK_LOOP_STEPS, 40);
    let step_s = Peek::PEN / PEEK_LOOP_STEPS as f64;
    assert!(
        (0.09..=0.105).contains(&step_s),
        "pen step {step_s:.4}s should match ~10 Hz cadence"
    );
    let mut keys = Vec::new();
    for i in 0..PEEK_LOOP_STEPS {
        let now = (i as f64 + 0.5) / PEEK_LOOP_STEPS as f64 * Peek::PEN;
        let (key, sample_now) = peek_loop_key(now);
        assert_eq!(key as usize, i);
        assert!((0.0..Peek::PEN).contains(&sample_now));
        keys.push((key, sample_now));
    }
    // One full cycle later maps to the exact same key and canonical timestamp.
    for (i, &(expected_key, expected_sample)) in keys.iter().enumerate() {
        let next_cycle = Peek::PEN + (i as f64 + 0.5) / PEEK_LOOP_STEPS as f64 * Peek::PEN;
        let (key, sample_now) = peek_loop_key(next_cycle);
        assert_eq!(key, expected_key);
        assert!((sample_now - expected_sample).abs() < 1e-12);
    }
}

#[cfg(feature = "test-support")]
mod window_tests {
    use super::*;
    use crate::cue::FrameCache;
    use gpui::{TestAppContext, VisualTestContext};
    use loft_config::Paths;
    use serde_json::json;

    struct Host {
        _home: tempfile::TempDir,
        _runtime: tokio::runtime::Runtime,
        store: Entity<AppStore>,
        button: Entity<CueButton>,
        visible: bool,
    }

    impl Host {
        fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
            let home = tempfile::tempdir().unwrap();
            let paths = Paths::new(home.path());
            let runtime = tokio::runtime::Runtime::new().unwrap();
            let handle = runtime.handle().clone();
            crate::theme::init(paths.clone(), cx);
            let store = cx.new(|cx| {
                let mut store = AppStore::unconnected(handle, paths, None, cx);
                store.conn = ConnState::Connected;
                store
            });
            let button =
                cx.new(|cx| CueButton::new(store.clone(), WeakEntity::new_invalid(), window, cx));
            Self {
                _home: home,
                _runtime: runtime,
                store,
                button,
                visible: true,
            }
        }
    }

    impl Render for Host {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .w(px(120.))
                .h(px(80.))
                .children(self.visible.then(|| self.button.clone()))
        }
    }

    fn thread_named(id: &str, status: &str) -> loft_protocol::Thread {
        serde_json::from_value(json!({
            "id": id, "project_id": "p", "title": id, "harness": "fake", "model": null,
            "interaction_mode": "ask", "cwd": "/", "status": status,
            "created_at_ms": 0, "updated_at_ms": 0,
        }))
        .unwrap()
    }

    fn draws(vcx: &mut VisualTestContext) {
        vcx.run_until_parked();
        vcx.update(|window, _| window.refresh());
        vcx.run_until_parked();
    }

    fn plays(vcx: &mut VisualTestContext, ms: u64) {
        for _ in 0..ms / 50 {
            vcx.executor().advance_clock(Duration::from_millis(50));
            draws(vcx);
        }
    }

    #[gpui::test]
    fn cue_button_pauses_when_inactive_and_resumes_on_activation(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (host, vcx) = cx.add_window_view(|window, cx| Host::new(window, cx));
        let (store, button) = host.read_with(vcx, |h, _| (h.store.clone(), h.button.clone()));
        draws(vcx);

        // Window starts inactive: a forced redraw with unchanged status must not
        // advance animation or arm a wake timer.
        let (rest_state, rest_pic) = button.read_with(vcx, |button, _| {
            assert!(
                button.wake.is_none(),
                "inactive window must not arm CueButton wake timer"
            );
            (
                (button.stepped, button.drawn.as_ref().map(|d| d.at)),
                button.drawn.as_ref().and_then(Drawn::snapshot),
            )
        });
        vcx.executor().advance_clock(Duration::from_secs(10));
        draws(vcx);
        button.read_with(vcx, |button, _| {
            assert!(button.wake.is_none());
            assert_eq!(
                (button.stepped, button.drawn.as_ref().map(|d| d.at)),
                rest_state,
                "forced inactive redraw with unchanged status must not step or redraw CueButton"
            );
        });

        // A static status update while inactive must still paint the new pose
        // (e.g. Mark::Bang for waiting_approval) without stepping or arming wake.
        store.update(vcx, |store, cx| {
            store.workspace.threads = vec![thread_named("t1", "waiting_approval")];
            cx.notify();
        });
        draws(vcx);
        let ask_state = button.read_with(vcx, |button, _| {
            assert!(button.wake.is_none());
            assert_eq!(button.stepped, rest_state.0);
            assert_eq!(button.peek.shows().0.mark, Some(aere_cue::Mark::Bang));
            let drawn = button.drawn.as_ref().expect("drawn after status update");
            assert_ne!(
                drawn.snapshot(),
                rest_pic,
                "inactive status change must still paint new static pose"
            );
            (button.stepped, Some(drawn.at))
        });

        // Another forced redraw while still inactive must stay frozen.
        vcx.executor().advance_clock(Duration::from_secs(10));
        draws(vcx);
        button.read_with(vcx, |button, _| {
            assert!(button.wake.is_none());
            assert_eq!(
                (button.stepped, button.drawn.as_ref().map(|d| d.at)),
                ask_state,
                "subsequent forced inactive redraw must not advance animation"
            );
        });

        // Activate window and trigger an active transition (Rest -> Ask knocks).
        vcx.update(|window, _| window.activate_window());
        store.update(vcx, |store, cx| {
            store.workspace.threads = vec![thread_named("t1", "idle")];
            cx.notify();
        });
        draws(vcx);
        store.update(vcx, |store, cx| {
            store.workspace.threads = vec![thread_named("t1", "waiting_approval")];
            cx.notify();
        });
        draws(vcx);
        button.read_with(vcx, |button, _| {
            assert!(
                button.wake.is_some(),
                "active CueButton must arm wake timer while animating"
            );
        });

        // Deactivating mid-animation cancels the timer immediately, and forced
        // inactive redraws must not advance the paused animation.
        vcx.deactivate_window();
        vcx.run_until_parked();
        let after_deactivate = button.read_with(vcx, |button, _| {
            assert!(
                button.wake.is_none(),
                "deactivating window must cancel CueButton wake timer"
            );
            (button.stepped, button.drawn.as_ref().map(|d| d.at))
        });
        vcx.executor().advance_clock(Duration::from_secs(2));
        draws(vcx);
        button.read_with(vcx, |button, _| {
            assert!(button.wake.is_none());
            assert_eq!(
                (button.stepped, button.drawn.as_ref().map(|d| d.at)),
                after_deactivate,
                "deactivated window must not step or redraw CueButton on forced refresh"
            );
        });

        // Reactivating resumes CueButton automatically without a manual notify.
        vcx.update(|window, _| window.activate_window());
        vcx.run_until_parked();
        button.read_with(vcx, |button, _| {
            assert!(
                button.wake.is_some(),
                "reactivating window must resume paused CueButton wake timer"
            );
        });
    }

    #[gpui::test]
    fn cue_button_caches_reuses_and_evicts_loop_images_cleanly(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (host, vcx) = cx.add_window_view(|window, cx| Host::new(window, cx));
        let (store, button) = host.read_with(vcx, |h, _| (h.store.clone(), h.button.clone()));
        vcx.update(|window, _| window.activate_window());
        draws(vcx);

        store.update(vcx, |store, cx| {
            store.workspace.threads = vec![thread_named("t1", "running")];
            cx.notify();
        });
        draws(vcx);
        // Settle the initial rise/pen fade-in into the steady-state working loop.
        plays(vcx, 1_500);

        // Step at the exact 97.5 ms cadence across one full 3.9 s PEN cycle.
        let step = Duration::from_micros(97_500);
        let mut first_cycle: HashMap<u8, Arc<RenderImage>> = HashMap::new();
        for _ in 0..PEEK_LOOP_STEPS {
            vcx.executor().advance_clock(step);
            draws(vcx);
            button.read_with(vcx, |button, _| {
                let drawn = button.drawn.as_ref().expect("drawn during cycle 1");
                let key = drawn.cached.expect("steady-state pose must hit PeekCache");
                let img = drawn.image.as_ref().expect("cached image");
                assert!(drawn.picture.is_none());
                first_cycle.entry(key).or_insert_with(|| img.clone());
            });
        }
        assert_eq!(
            first_cycle.len(),
            PEEK_LOOP_STEPS,
            "expected all 40 loop poses cached after one PEN cycle"
        );
        button.read_with(vcx, |button, _| {
            assert_eq!(button.cache.len(), PEEK_LOOP_STEPS);
        });

        // Cycle 2: every repeated pose must reuse the exact same Arc<RenderImage>.
        let mut reused = 0usize;
        for _ in 0..PEEK_LOOP_STEPS {
            vcx.executor().advance_clock(step);
            draws(vcx);
            button.read_with(vcx, |button, _| {
                let drawn = button.drawn.as_ref().expect("drawn during cycle 2");
                let key = drawn.cached.expect("steady-state pose must hit PeekCache");
                let img = drawn.image.as_ref().expect("cached image");
                let prev = first_cycle.get(&key).expect("seen in cycle 1");
                assert!(
                    Arc::ptr_eq(img, prev),
                    "repeated pose key {key} must reuse cached RenderImage"
                );
                reused += 1;
            });
        }
        assert_eq!(reused, PEEK_LOOP_STEPS);
        drop(first_cycle);

        // Hiding CueButton drops DetachGuard and evicts all cached textures.
        host.update(vcx, |h, cx| {
            h.visible = false;
            cx.notify();
        });
        draws(vcx);
        button.read_with(vcx, |button, _| {
            assert!(button.cache.is_empty(), "cache must clear when hidden");
            assert!(
                button.drawn.is_none(),
                "active frame must clear when hidden"
            );
        });

        // Reopening repopulates the cache, and toggling Reduce Motion mid-loop
        // clears the cache cleanly.
        host.update(vcx, |h, cx| {
            h.visible = true;
            cx.notify();
        });
        draws(vcx);
        plays(vcx, 600);
        button.read_with(vcx, |button, _| {
            assert!(!button.cache.is_empty());
        });

        vcx.update(|_, cx| cx.set_reduce_motion(true));
        store.update(vcx, |store, cx| {
            store.workspace.threads = vec![thread_named("t1", "waiting_approval")];
            cx.notify();
        });
        draws(vcx);
        button.read_with(vcx, |button, _| {
            assert!(
                button.cache.is_empty(),
                "loop cache must clear under Reduce Motion"
            );
            assert!(
                button.old.is_some(),
                "toggling Reduce Motion mid-loop must crossfade from cached frame"
            );
        });
    }

    #[gpui::test]
    fn cue_button_completion_pose_bypasses_warmed_cache_and_resumes_after_expiry(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        let (host, vcx) = cx.add_window_view(|window, cx| Host::new(window, cx));
        let (store, button) = host.read_with(vcx, |h, _| (h.store.clone(), h.button.clone()));
        vcx.update(|window, _| window.activate_window());
        draws(vcx);

        // Two running threads warm the full working PeekCache.
        store.update(vcx, |store, cx| {
            store.workspace.threads =
                vec![thread_named("t1", "running"), thread_named("t2", "running")];
            cx.notify();
        });
        draws(vcx);
        plays(vcx, 1_500);

        let step = Duration::from_micros(97_500);
        let mut warmed: HashMap<u8, Arc<RenderImage>> = HashMap::new();
        for _ in 0..PEEK_LOOP_STEPS {
            vcx.executor().advance_clock(step);
            draws(vcx);
            button.read_with(vcx, |button, _| {
                let drawn = button.drawn.as_ref().expect("warmed frame");
                let key = drawn.cached.expect("cached while working");
                let img = drawn.image.as_ref().expect("image");
                warmed.entry(key).or_insert_with(|| img.clone());
            });
        }
        assert_eq!(warmed.len(), PEEK_LOOP_STEPS);

        // Press before t1 finishes so Peek enters the settled completion pose
        // (Agents::Work + happy_until without Act::Finishes), then release and
        // let springs settle while happy_until is still active.
        button.update(vcx, |button, cx| button.press(true, cx));
        draws(vcx);
        store.update(vcx, |store, cx| {
            store.workspace.threads =
                vec![thread_named("t1", "idle"), thread_named("t2", "running")];
            cx.notify();
        });
        draws(vcx);
        button.update(vcx, |button, cx| button.press(false, cx));
        plays(vcx, 1_100);

        button.read_with(vcx, |button, _| {
            assert!(button.peek.loops(), "t2 is still working");
            assert!(!button.peek.moves(), "springs settled before happy expiry");
            assert!(!button.peek.is_interactive());
            assert!(button.peek.next().is_some(), "happy_until still active");
            assert!(
                !button.peek.is_steady_loop(),
                "completion pose must be excluded from steady loop cache"
            );
            assert_eq!(button.peek.shows().0.eyes, aere_cue::Eyes::Happy);
            assert!(button.peek.shows().0.stamped);
            let drawn = button.drawn.as_ref().expect("drawn in completion pose");
            assert!(
                drawn.cached.is_none(),
                "warmed normal cache must never suppress the completion pose"
            );
        });

        // Advance past the 2.4 s completion deadline and settle back into normal work.
        plays(vcx, 2_500);
        vcx.executor().advance_clock(step);
        draws(vcx);

        button.read_with(vcx, |button, _| {
            assert!(button.peek.is_steady_loop());
            assert_eq!(button.peek.shows().0.eyes, aere_cue::Eyes::Open);
            assert!(!button.peek.shows().0.stamped);
            let drawn = button
                .drawn
                .as_ref()
                .expect("drawn after completion expiry");
            let key = drawn.cached.expect("must resume hitting PeekCache");
            let img = drawn.image.as_ref().expect("cached image");
            let prev = warmed.get(&key).expect("warmed key");
            assert!(
                Arc::ptr_eq(img, prev),
                "completion pose must not poison warmed PeekCache entries"
            );
        });
    }

    #[gpui::test]
    fn frame_cache_eviction_drops_lru_render_image(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (_, vcx) = cx.add_window_view(|window, cx| Host::new(window, cx));
        let pic = |v: u8| {
            Some(Picture {
                x: 0,
                y: 0,
                width: 2,
                height: 2,
                bgra: vec![v; 16],
            })
        };
        vcx.update(|window, cx| {
            let mut cache: FrameCache<u8, u8, 2> = FrameCache::default();
            let (_, img0) = cache.get_or_insert(1, 0, window, cx, || pic(10));
            let weak0 = Arc::downgrade(&img0.expect("image 0"));
            let (_, img1) = cache.get_or_insert(1, 1, window, cx, || pic(20));
            let weak1 = Arc::downgrade(&img1.expect("image 1"));
            assert_eq!(cache.len(), 2);

            // Inserting a 3rd key evicts LRU key 0 and drops its RenderImage.
            let (_, img2) = cache.get_or_insert(1, 2, window, cx, || pic(30));
            let weak2 = Arc::downgrade(&img2.expect("image 2"));
            assert_eq!(cache.len(), 2);
            assert!(weak0.upgrade().is_none(), "evicted image 0 must be dropped");
            assert!(weak1.upgrade().is_some(), "retained image 1 must stay live");
            assert!(weak2.upgrade().is_some(), "new image 2 must stay live");

            // Scope change clears all remaining cached images.
            let (_, img3) = cache.get_or_insert(2, 0, window, cx, || pic(40));
            let weak3 = Arc::downgrade(&img3.expect("image 3"));
            assert_eq!(cache.len(), 1);
            assert!(weak1.upgrade().is_none(), "scope change must drop image 1");
            assert!(weak2.upgrade().is_none(), "scope change must drop image 2");
            assert!(
                weak3.upgrade().is_some(),
                "new scope image 3 must stay live"
            );

            cache.clear(Some(window), cx);
            assert!(cache.is_empty());
            assert!(weak3.upgrade().is_none(), "clear must drop image 3");
        });
    }

    #[gpui::test]
    fn cue_button_reduce_motion_toggle_while_inactive_clears_cache_and_updates_pose(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        let (host, vcx) = cx.add_window_view(|window, cx| Host::new(window, cx));
        let (store, button) = host.read_with(vcx, |h, _| (h.store.clone(), h.button.clone()));
        vcx.update(|window, _| window.activate_window());
        draws(vcx);

        store.update(vcx, |store, cx| {
            store.workspace.threads = vec![thread_named("t1", "running")];
            cx.notify();
        });
        draws(vcx);
        plays(vcx, 1_500);

        // Populate cached loop frame, then deactivate the window.
        vcx.executor().advance_clock(Duration::from_micros(97_500));
        draws(vcx);
        vcx.deactivate_window();
        vcx.run_until_parked();

        let before = button.read_with(vcx, |button, _| {
            assert!(!button.cache.is_empty(), "cache warm before deactivation");
            assert!(button.drawn.as_ref().is_some_and(|d| d.cached.is_some()));
            assert!(button.wake.is_none());
            button.stepped
        });

        // Toggle Reduce Motion alone (no status or inks change) while inactive.
        vcx.update(|_, cx| cx.set_reduce_motion(true));
        draws(vcx);

        let reduced_state = button.read_with(vcx, |button, _| {
            assert!(
                button.wake.is_none(),
                "inactive mode toggle must not arm wake"
            );
            assert_eq!(button.stepped, before, "inactive mode toggle must not step");
            assert!(
                button.cache.is_empty(),
                "toggling Reduce Motion while inactive must evict cached loop images"
            );
            assert!(
                button.old.is_none(),
                "inactive Reduce Motion toggle must snap without crossfade timer"
            );
            let drawn = button.drawn.as_ref().expect("drawn in Reduce Motion");
            assert!(drawn.cached.is_none());
            assert!(drawn.reduced);
            (button.stepped, Some(drawn.at))
        });

        // Another forced inactive redraw must stay frozen.
        vcx.executor().advance_clock(Duration::from_secs(5));
        draws(vcx);
        button.read_with(vcx, |button, _| {
            assert!(button.wake.is_none());
            assert_eq!(
                (button.stepped, button.drawn.as_ref().map(|d| d.at)),
                reduced_state
            );
        });
    }
}
