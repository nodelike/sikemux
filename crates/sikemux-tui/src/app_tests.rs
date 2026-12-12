use super::*;
use crate::demo::demo_state;
use crate::place::Place;
use sikemux_view::layout::{Pane, PaneKind, ProjectLayout, Tab};

fn drain_actions(rx: &mut mpsc::UnboundedReceiver<ClientAction>) -> Vec<ClientAction> {
    let mut out = Vec::new();
    while let Ok(action) = rx.try_recv() {
        out.push(action);
    }
    out
}

fn press_enter(state: &mut AppState, tx: &mpsc::UnboundedSender<ClientAction>) {
    handle_key(state, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), tx);
}

fn select_project_via_left_rail(
    state: &mut AppState,
    project_id: &str,
    tx: &mpsc::UnboundedSender<ClientAction>,
) {
    state.focus = FocusPane::LeftRail;
    let idx = state
        .left_rows()
        .iter()
        .position(|row| matches!(row, LeftRow::Project { project_id: pid } if pid == project_id))
        .expect("project row exists in left rail");
    state.left_selected = idx;
    press_enter(state, tx);
}

#[test]
fn switching_projects_focuses_project_agent_and_restores_previous() {
    let mut state = demo_state();
    state.sync_agent_selected();
    let (tx, mut rx) = mpsc::unbounded_channel();

    // Start on proj-sikemux viewing non-chief agent-cli.
    assert_eq!(
        state.place().active_project.as_deref(),
        Some("proj-sikemux")
    );
    assert_eq!(state.place().active_agent.as_deref(), Some("agent-cli"));

    // Switch to proj-front: should focus agent-web, detach agent-cli, attach agent-web, and focus composer.
    select_project_via_left_rail(&mut state, "proj-front", &tx);
    assert_eq!(state.place().active_project.as_deref(), Some("proj-front"));
    assert_eq!(state.place().active_agent.as_deref(), Some("agent-web"));
    assert_eq!(state.focus, FocusPane::Composer);
    assert_eq!(state.narrow_tab, NarrowTab::Chat);

    let right_rows = state.right_agent_rows();
    assert!(matches!(
        right_rows.get(state.agent_selected),
        Some(RightAgentRow::Agent { agent, .. }) if agent.agent_id == "agent-web"
    ));

    let actions = drain_actions(&mut rx);
    assert!(actions.iter().any(|a| matches!(
        a,
        ClientAction::DetachChat { agent_id, .. } if agent_id == "agent-cli"
    )));
    assert!(actions.iter().any(|a| matches!(
        a,
        ClientAction::AttachChat { agent_id, .. } if agent_id == "agent-web"
    )));
    assert!(actions.iter().any(|a| matches!(
        a,
        ClientAction::SetOnScreen { agent_ids, focused: true, .. }
            if agent_ids.as_slice() == ["agent-web"]
    )));

    // Switch back to proj-sikemux: should restore remembered agent-cli (not @Chief).
    select_project_via_left_rail(&mut state, "proj-sikemux", &tx);
    assert_eq!(
        state.place().active_project.as_deref(),
        Some("proj-sikemux")
    );
    assert_eq!(state.place().active_agent.as_deref(), Some("agent-cli"));
    assert_eq!(state.focus, FocusPane::Composer);

    let right_rows = state.right_agent_rows();
    assert!(matches!(
        right_rows.get(state.agent_selected),
        Some(RightAgentRow::Agent { agent, .. }) if agent.agent_id == "agent-cli"
    ));

    let actions = drain_actions(&mut rx);
    assert!(actions.iter().any(|a| matches!(
        a,
        ClientAction::DetachChat { agent_id, .. } if agent_id == "agent-web"
    )));
    assert!(actions.iter().any(|a| matches!(
        a,
        ClientAction::AttachChat { agent_id, .. } if agent_id == "agent-cli"
    )));
}

#[test]
fn switching_project_prefers_layout_tab_then_chief() {
    let mut state = demo_state();
    // Start on proj-front so proj-sikemux has not been remembered in this session yet.
    state.place_mut().active_project = Some("proj-front".into());
    state.place_mut().active_agent = Some("agent-web".into());
    state.place_mut().project_active_agent.clear();
    let (tx, mut rx) = mpsc::unbounded_channel();

    // Without a layout tab on proj-sikemux, falls back to @Chief.
    select_project_via_left_rail(&mut state, "proj-sikemux", &tx);
    assert_eq!(state.place().active_agent.as_deref(), Some("agent-chief"));
    drain_actions(&mut rx);

    // Reset memory and set core GUI active tab on proj-sikemux to agent-audit.
    state.place_mut().active_project = Some("proj-front".into());
    state.place_mut().active_agent = Some("agent-web".into());
    state.place_mut().project_active_agent.clear();
    if let Some(view) = state.place_mut().device_view.as_mut() {
        view.layout.projects.insert(
            "proj-sikemux".into(),
            ProjectLayout {
                active: Some("tab-audit".into()),
                tabs: vec![Tab {
                    id: "tab-audit".into(),
                    title: None,
                    pane: Pane::View {
                        id: "pane-audit".into(),
                        kind: PaneKind::Agent,
                        target: "agent-audit".into(),
                    },
                    preview: false,
                }],
            },
        );
    }

    select_project_via_left_rail(&mut state, "proj-sikemux", &tx);
    assert_eq!(state.place().active_agent.as_deref(), Some("agent-audit"));
}

#[test]
fn switching_to_empty_project_clears_agent_and_stays_clear_on_device_view() {
    let mut state = demo_state();
    let (tx, mut rx) = mpsc::unbounded_channel();

    // proj-bench has zero open agents.
    select_project_via_left_rail(&mut state, "proj-bench", &tx);
    assert_eq!(state.place().active_project.as_deref(), Some("proj-bench"));
    assert_eq!(state.place().active_agent, None);
    // Focus stays out of Composer so `n` can immediately open NewChat for proj-bench.
    assert_ne!(state.focus, FocusPane::Composer);

    let actions = drain_actions(&mut rx);
    assert!(actions.iter().any(|a| matches!(
        a,
        ClientAction::DetachChat { agent_id, .. } if agent_id == "agent-cli"
    )));
    assert!(actions.iter().any(|a| matches!(
        a,
        ClientAction::SetOnScreen { agent_ids, focused: false, .. } if agent_ids.is_empty()
    )));
    assert!(!actions
        .iter()
        .any(|a| matches!(a, ClientAction::AttachChat { .. })));

    // A subsequent DeviceView refresh must not hijack active_agent back to another project.
    let view = state
        .device_view()
        .cloned()
        .expect("demo device view present");
    handle_core_update(
        &mut state,
        CoreUpdate::DeviceView {
            place: Place::This,
            view: Box::new(view),
        },
        &tx,
    );
    assert_eq!(state.place().active_project.as_deref(), Some("proj-bench"));
    assert_eq!(state.place().active_agent, None);
}

#[test]
fn quick_switch_cross_project_updates_project_and_remembers_both() {
    let mut state = demo_state();
    let (tx, mut rx) = mpsc::unbounded_channel();

    // Open QuickSwitch (^K), search "Briar" (agent-web in proj-front), press Enter.
    handle_key(
        &mut state,
        KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL),
        &tx,
    );
    for ch in "Briar".chars() {
        handle_key(
            &mut state,
            KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE),
            &tx,
        );
    }
    press_enter(&mut state, &tx);
    drain_actions(&mut rx);

    assert_eq!(state.place().active_project.as_deref(), Some("proj-front"));
    assert_eq!(state.place().active_agent.as_deref(), Some("agent-web"));
    assert_eq!(state.focus, FocusPane::Composer);
    assert_eq!(
        state
            .place()
            .project_active_agent
            .get("proj-sikemux")
            .map(String::as_str),
        Some("agent-cli")
    );
    assert_eq!(
        state
            .place()
            .project_active_agent
            .get("proj-front")
            .map(String::as_str),
        Some("agent-web")
    );
}
