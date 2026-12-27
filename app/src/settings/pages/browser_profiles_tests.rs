use gpui::{size, Bounds, Modifiers, Pixels, Render, TestAppContext, VisualTestContext};
use serde_json::json;
use sikemux_calls::browser_profiles::{BrowserProfileSetSpaceAnswer, BrowserProfileUpsertAnswer};
use sikemux_calls::call;
use sikemux_view::browser_profiles::{default_profile, DEFAULT_PROFILE_ID};
use sikemux_view::prefs::Preferences;
use tokio::sync::mpsc;

use super::*;
use crate::core::{Ask, Link, Update};
use crate::hosts::Place;
use crate::reads::Read;
use crate::settings::Page;

struct Shown(Entity<Workbench>);

impl Render for Shown {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = self
            .0
            .update(cx, |bench, cx| crate::settings::view(bench, window, cx));
        let front = self.0.update(cx, |bench, cx| bench.front(None, cx));
        let dialog = front.and_then(|front| match front {
            crate::overlays::Front::Dialog(dialog) => Some(dialog),
            _ => None,
        });
        div()
            .relative()
            .size_full()
            .child(settings)
            .children(dialog)
    }
}

fn drawn(window: &mut VisualTestContext, id: &str) -> Vec<Bounds<Pixels>> {
    window.update(|window, _| {
        gpui_base::test_support::snapshots(window)
            .into_iter()
            .filter(|element| element.visible())
            .filter(|element| element.path().iter().any(|part| part.to_string() == id))
            .map(|element| element.bounds())
            .collect()
    })
}

fn settle(window: &mut VisualTestContext) {
    for _ in 0..3 {
        window.update(|window, _| window.refresh());
        window.run_until_parked();
    }
}

#[gpui::test]
fn clicking_new_profile_opens_modal_and_creates_without_panicking(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        theme::install(cx);
    });
    let (updates, from_core) = mpsc::unbounded_channel();
    let (asks, mut asked) = mpsc::unbounded_channel();
    let link = Link {
        updates: from_core,
        asks: asks.into(),
    };
    let mut profiles = vec![
        default_profile(),
        BrowserProfile {
            id: "profile-2".into(),
            slug: "profile-2".into(),
            name: "Work".into(),
            description: String::new(),
            access: ProfileAccess::Standard,
            is_default_store: false,
            created_at: 1,
        },
    ];
    let mut bench_handle = None;
    let (_, window) = cx.add_window_view(|window, cx| {
        let bench = cx.new(|cx| Workbench::new(link, window, cx));
        bench.update(cx, |bench, cx| {
            crate::settings::open(bench, Page::Browser, window, cx)
        });
        bench_handle = Some(bench.clone());
        let shown = cx.new(|_| Shown(bench));
        gpui_kit::base::Root::new(shown, window, cx)
    });
    let bench = bench_handle.expect("workbench created");
    window.simulate_resize(size(px(1400.), px(1000.)));

    let send_prefs = |profiles: &[BrowserProfile]| {
        let prefs = Preferences {
            browser_profiles: profiles.to_vec(),
            ..Preferences::default()
        };
        updates
            .send(Update::Read(Place::This, Read::Preferences, json!(prefs)))
            .expect("window listens");
    };
    send_prefs(&profiles);
    settle(window);

    let new_btn = drawn(window, "bp-new-profile");
    assert_eq!(new_btn.len(), 1, "New profile button is visible in header");
    window.simulate_click(new_btn[0].center(), Modifiers::none());
    settle(window);

    window.update(|window, cx| {
        let name_input = {
            let modal = bench
                .read(cx)
                .overlays
                .adding_browser_profile
                .as_ref()
                .expect("Modal M1 opened");
            assert!(!modal.agent_access_open, "Agent access starts folded");
            modal.name_input.clone()
        };
        name_input.update(cx, |input, cx| {
            input.set_value("Client staging", window, cx);
        });
    });
    settle(window);

    let create_btn = drawn(window, "bp-modal-create");
    assert_eq!(create_btn.len(), 1, "Create CTA is visible");
    window.simulate_click(create_btn[0].center(), Modifiers::none());
    settle(window);

    let mut created = None;
    while let Ok(ask) = asked.try_recv() {
        let Ask::Request(method, reply) = ask else {
            continue;
        };
        if let Some(params) = method.params_of::<call::BrowserProfileUpsert>() {
            assert_eq!(params.name, "Client staging");
            let profile = BrowserProfile {
                id: "profile-3".into(),
                slug: "client-staging".into(),
                name: params.name,
                description: params.description.unwrap_or_default(),
                access: params.access.unwrap_or_default(),
                is_default_store: false,
                created_at: 2,
            };
            profiles.push(profile.clone());
            created = Some(profile.clone());
            let answer = BrowserProfileUpsertAnswer {
                profile,
                profiles: profiles.clone(),
                global_default_id: DEFAULT_PROFILE_ID.into(),
            };
            let _ = reply.send(Ok(json!(answer)));
        }
    }
    assert!(created.is_some(), "upsert request was sent");
    settle(window);

    window.update(|_, cx| {
        let bench = bench.read(cx);
        assert!(
            bench.overlays.adding_browser_profile.is_none(),
            "Modal closes after creation"
        );
        let fields = super::super::state(bench, cx)
            .and_then(|pages| pages.browser_profiles.as_ref())
            .expect("browser profiles page initialized");
        assert_eq!(fields.selected.as_deref(), Some("profile-3"));
    });

    send_prefs(&profiles);
    settle(window);

    window.update(|_, cx| {
        let bench = bench.read(cx);
        let fields = super::super::state(bench, cx)
            .and_then(|pages| pages.browser_profiles.as_ref())
            .expect("browser profiles page initialized");
        assert_eq!(fields.selected.as_deref(), Some("profile-3"));
    });
}

#[gpui::test]
fn modal_space_prefill_submits_and_assigns_without_duplicating(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        theme::install(cx);
    });
    let (updates, from_core) = mpsc::unbounded_channel();
    let (asks, mut asked) = mpsc::unbounded_channel();
    let link = Link {
        updates: from_core,
        asks: asks.into(),
    };
    let mut profiles = vec![default_profile()];
    let mut bench_handle = None;
    let (_, window) = cx.add_window_view(|window, cx| {
        let bench = cx.new(|cx| Workbench::new(link, window, cx));
        bench_handle = Some(bench.clone());
        let shown = cx.new(|_| Shown(bench));
        gpui_kit::base::Root::new(shown, window, cx)
    });
    let bench = bench_handle.expect("workbench created");
    window.simulate_resize(size(px(1200.), px(900.)));

    let send_prefs = |profiles: &[BrowserProfile]| {
        let prefs = Preferences {
            browser_profiles: profiles.to_vec(),
            ..Preferences::default()
        };
        updates
            .send(Update::Read(Place::This, Read::Preferences, json!(prefs)))
            .expect("window listens");
    };
    send_prefs(&profiles);
    settle(window);

    // Open Modal M1 for a Space with initial_name prefilled.
    window.update(|window, cx| {
        bench.update(cx, |bench, cx| {
            bench.open_new_browser_profile_modal(
                NewProfileTarget::Space {
                    space_id: "space-work".into(),
                    space_name: "Work".into(),
                },
                Some("Work".into()),
                window,
                cx,
            );
        });
    });
    settle(window);

    // Submitting immediately uses prefilled "Work" and assigns it to the Space.
    let create_btn = drawn(window, "bp-modal-create");
    assert_eq!(create_btn.len(), 1);
    window.simulate_click(create_btn[0].center(), Modifiers::none());
    settle(window);

    let mut assigned_space = false;
    while let Ok(ask) = asked.try_recv() {
        let Ask::Request(method, reply) = ask else {
            continue;
        };
        if let Some(params) = method.params_of::<call::BrowserProfileUpsert>() {
            assert_eq!(params.name, "Work");
            let profile = BrowserProfile {
                id: "profile-work".into(),
                slug: "work".into(),
                name: params.name,
                description: String::new(),
                access: ProfileAccess::Standard,
                is_default_store: false,
                created_at: 2,
            };
            profiles.push(profile.clone());
            let answer = BrowserProfileUpsertAnswer {
                profile,
                profiles: profiles.clone(),
                global_default_id: DEFAULT_PROFILE_ID.into(),
            };
            let _ = reply.send(Ok(json!(answer)));
        }
    }
    settle(window);
    while let Ok(ask) = asked.try_recv() {
        let Ask::Request(method, reply) = ask else {
            continue;
        };
        if let Some(params) = method.params_of::<call::BrowserProfileSetSpace>() {
            assert_eq!(params.space_id, "space-work");
            assert_eq!(params.profile_id.as_deref(), Some("profile-work"));
            assigned_space = true;
            let _ = reply.send(Ok(json!(BrowserProfileSetSpaceAnswer {
                space_id: "space-work".into(),
                profile: profiles.last().cloned(),
                created: false,
            })));
        }
    }
    assert!(assigned_space, "newly created profile assigned to Space");

    // Duplicate name is blocked when opening Modal M1 again.
    send_prefs(&profiles);
    settle(window);
    window.update(|window, cx| {
        assert!(
            bench.read(cx).has_browser_profile_named("work", None),
            "Work profile is registered in preferences"
        );
        bench.update(cx, |bench, cx| {
            bench.open_new_browser_profile_modal(
                NewProfileTarget::Settings,
                Some("work".into()),
                window,
                cx,
            );
        });
    });
    settle(window);
    while asked.try_recv().is_ok() {}
    let create_btn = drawn(window, "bp-modal-create");
    window.simulate_click(create_btn[0].center(), Modifiers::none());
    settle(window);
    let mut duplicate_upsert_sent = false;
    while let Ok(ask) = asked.try_recv() {
        if let Ask::Request(method, _) = ask {
            if method.params_of::<call::BrowserProfileUpsert>().is_some() {
                duplicate_upsert_sent = true;
            }
        }
    }
    assert!(
        !duplicate_upsert_sent,
        "duplicate profile name must not send upsert"
    );
}
