// Changed for Aere Agents: new here.

use super::*;

#[test]
fn peek_loop_key_quantizes_into_twelve_canonical_buckets() {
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

    fn thread_with_status(status: &str) -> loft_protocol::Thread {
        serde_json::from_value(json!({
            "id": "t1", "project_id": "p", "title": "t", "harness": "fake", "model": null,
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

        // Trigger an autonomous animation (Agents::Ask knocks & moves) while window is inactive.
        store.update(vcx, |store, cx| {
            store.workspace.threads = vec![thread_with_status("waiting_approval")];
            cx.notify();
        });
        draws(vcx);

        let before_inactive = button.read_with(vcx, |button, _| {
            assert!(
                button.wake.is_none(),
                "inactive window must not arm CueButton wake timer"
            );
            (button.stepped, button.drawn.as_ref().map(|d| d.at))
        });
        vcx.executor().advance_clock(Duration::from_secs(10));
        vcx.run_until_parked();
        button.read_with(vcx, |button, _| {
            assert!(button.wake.is_none());
            assert_eq!(
                (button.stepped, button.drawn.as_ref().map(|d| d.at)),
                before_inactive,
                "inactive window must not step or redraw CueButton"
            );
        });

        // Activating the window resumes CueButton cleanly without a manual notify.
        vcx.update(|window, _| window.activate_window());
        vcx.run_until_parked();
        button.read_with(vcx, |button, _| {
            assert!(
                button.wake.is_some(),
                "activating window must arm CueButton wake timer while moving"
            );
        });

        // Deactivating cancels the armed timer immediately.
        vcx.deactivate_window();
        vcx.run_until_parked();
        let after_deactivate = button.read_with(vcx, |button, _| {
            assert!(
                button.wake.is_none(),
                "deactivating window must cancel CueButton wake timer"
            );
            (button.stepped, button.drawn.as_ref().map(|d| d.at))
        });
        vcx.executor().advance_clock(Duration::from_secs(10));
        vcx.run_until_parked();
        button.read_with(vcx, |button, _| {
            assert!(button.wake.is_none());
            assert_eq!(
                (button.stepped, button.drawn.as_ref().map(|d| d.at)),
                after_deactivate,
                "deactivated window must not step or redraw CueButton"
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
            store.workspace.threads = vec![thread_with_status("running")];
            cx.notify();
        });
        draws(vcx);
        // Settle the initial rise/pen fade-in into the steady-state working loop.
        plays(vcx, 1_500);

        // Cycle 1: populate all 12 quantized poses and record their RenderImage pointers.
        let mut first_cycle: HashMap<u8, Arc<RenderImage>> = HashMap::new();
        for _ in 0..42 {
            vcx.executor().advance_clock(Duration::from_millis(100));
            draws(vcx);
            button.read_with(vcx, |button, _| {
                if let Some(drawn) = &button.drawn
                    && let Some(key) = drawn.cached
                    && let Some(img) = &drawn.image
                {
                    assert!(drawn.picture.is_none());
                    first_cycle.entry(key).or_insert_with(|| img.clone());
                }
            });
        }
        assert_eq!(
            first_cycle.len(),
            PEEK_LOOP_STEPS,
            "expected all 12 loop poses cached after one PEN cycle"
        );
        button.read_with(vcx, |button, _| {
            assert_eq!(button.cache.len(), PEEK_LOOP_STEPS);
        });

        // Cycle 2: every repeated pose must reuse the exact same Arc<RenderImage>.
        let mut reused = 0usize;
        for _ in 0..42 {
            vcx.executor().advance_clock(Duration::from_millis(100));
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
        assert!(reused >= PEEK_LOOP_STEPS);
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
            store.workspace.threads = vec![thread_with_status("waiting_approval")];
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
}
