use gpui::{size, Bounds, Modifiers, Pixels, Render, TestAppContext, VisualTestContext};
use serde_json::{json, Value};
use tokio::sync::mpsc;

use super::*;
use crate::core::{Ask, Link, Update};
use crate::hosts::Place;
use crate::reads::Read;
use crate::settings::Page;

struct Shown(Entity<Workbench>);

impl Render for Shown {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.0
            .update(cx, |bench, cx| crate::settings::view(bench, window, cx))
    }
}

fn held(plugin: &str) -> ShownSignIn {
    ShownSignIn {
        plugin: plugin.into(),
        identity: "one".into(),
        label: "one".into(),
    }
}

struct Vaulted {
    vault: ShownVault,
    asks: mpsc::UnboundedReceiver<Ask>,
    updates: mpsc::UnboundedSender<Update>,
}

impl Vaulted {
    fn tell(&self) {
        let listed: Vec<Value> = ["kept", "shared", "last"]
            .map(|id| json!({ "id": id, "name": id, "enabled": true, "signedIn": true }))
            .into();
        let read = Update::Read(Place::This, Read::Plugins, json!(listed));
        self.updates.send(read).expect("the window listens");
    }

    fn answer(&mut self) -> Vec<(String, bool)> {
        let mut moved = Vec::new();
        while let Ok(ask) = self.asks.try_recv() {
            let Ask::Request(method, reply) = ask else {
                continue;
            };
            if method.params_of::<call::Vault>().is_some() {
                let _ = reply.send(Ok(json!(self.vault)));
            } else if let Some(keep) = method.params_of::<call::VaultKeep>() {
                self.vault.kept.retain(|kept| kept.plugin != keep.plugin);
                self.vault
                    .sign_ins
                    .retain(|kept| kept.plugin != keep.plugin);
                match keep.kept {
                    true => self.vault.kept.push(held(&keep.plugin)),
                    false => self.vault.sign_ins.push(held(&keep.plugin)),
                }
                moved.push((keep.plugin, keep.kept));
                let _ = reply.send(Ok(Value::Null));
            }
        }
        moved
    }
}

fn settle(core: &mut Vaulted, window: &mut VisualTestContext) -> Vec<(String, bool)> {
    let mut moved = Vec::new();
    for _ in 0..4 {
        window.update(|window, _| window.refresh());
        window.run_until_parked();
        let asked = core.answer();
        if !asked.is_empty() {
            core.tell();
        }
        moved.extend(asked);
    }
    moved
}

fn drawn(window: &mut VisualTestContext, id: &str) -> Vec<Bounds<Pixels>> {
    window.update(|window, _| {
        let mut found: Vec<_> = gpui_base::test_support::snapshots(window)
            .into_iter()
            .filter(|element| element.visible())
            .filter(|element| (element.path().iter()).any(|part| part.to_string().starts_with(id)))
            .map(|element| element.bounds())
            .collect();
        found.sort_by(|one, other| f32::from(one.origin.y).total_cmp(&f32::from(other.origin.y)));
        found.dedup_by_key(|bounds| bounds.origin.y);
        found
    })
}

#[gpui::test]
fn moving_a_kept_sign_in_redraws_its_one_line_row(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        theme::install(cx);
    });
    let (updates, from_core) = mpsc::unbounded_channel();
    let (asks, asked) = mpsc::unbounded_channel();
    let link = Link {
        updates: from_core,
        asks: asks.into(),
    };
    let mut core = Vaulted {
        vault: ShownVault {
            status: ShownStatus::Open,
            holders: 1,
            kept: vec![held("kept")],
            sign_ins: vec![held("shared"), held("last")],
            ..ShownVault::default()
        },
        asks: asked,
        updates,
    };
    let (_, window) = cx.add_window_view(|window, cx| {
        let bench = cx.new(|cx| Workbench::new(link, window, cx));
        bench.update(cx, |bench, cx| {
            crate::settings::open(bench, Page::Connectors, window, cx)
        });
        let shown = cx.new(|_| Shown(bench));
        gpui_kit::base::Root::new(shown, window, cx)
    });
    window.simulate_resize(size(px(1400.), px(1000.)));
    core.tell();
    settle(&mut core, window);

    let rows: Vec<Pixels> = drawn(window, "connector-configure-")
        .iter()
        .map(|button| button.origin.y)
        .collect();
    assert_eq!(rows.len(), 3, "a row for each connector");
    assert_eq!(
        rows[1] - rows[0],
        rows[2] - rows[1],
        "the kept sign-in's row is as tall as the others'"
    );

    let configure_kept = drawn(window, "connector-configure-kept");
    assert_eq!(configure_kept.len(), 1);
    window.simulate_click(configure_kept[0].center(), Modifiers::none());
    settle(&mut core, window);

    let keep_switch = drawn(window, "connector-local-kept");
    assert_eq!(keep_switch.len(), 1, "inline configure shows local toggle");
    window.simulate_click(keep_switch[0].center(), Modifiers::none());
    let moved = settle(&mut core, window);
    assert_eq!(moved, [("kept".to_owned(), false)]);
    assert!(
        drawn(window, "connector-local-pill-kept").is_empty(),
        "the row dropped its THIS HOST pill after syncing"
    );
}
