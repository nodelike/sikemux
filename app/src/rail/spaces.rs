//! The workspace chief row and the workspace context menu.

use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::{
    div, AnyElement, Context, IntoElement, ParentElement, SharedString, Styled, Window,
};
use sikemux_wire::protocol::{AgentGroup, AgentStatus};

use crate::icons::Icon;
use crate::store::WindowScope;
use crate::theme::{Tokens, SPACE_1};
use crate::ui::{self, IconButton, Row};
use crate::workbench::{Strip, Workbench};

/// What a right click on the workspace `space` offers: its @Chief, its Playbook, and its row in
/// Settings → Workspaces.
pub(crate) fn workspace_menu(
    bench: &Workbench,
    space: &str,
    cx: &mut Context<Workbench>,
) -> Option<impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static> {
    let known = (bench.this_view()?.workspace.spaces.iter()).find(|known| known.id == space)?;
    let scope = WindowScope::Space(known.id.clone());
    let offered = bench.scope != scope;
    let open = bench.window_on(&scope, cx).is_some();
    let (bench, space) = (cx.entity(), known.id.clone());
    Some(
        move |mut popup: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
            let item = |label: &'static str,
                    icon: Icon,
                    act: fn(&mut Workbench, String, &mut Window, &mut Context<Workbench>)| {
            let (bench, space) = (bench.clone(), space.clone());
            PopupMenuItem::new(label)
                .icon(icon)
                .on_click(move |_, window, cx| {
                    bench.update(cx, |bench, cx| act(bench, space.clone(), window, cx));
                })
        };
            popup = popup
                .item(item(
                    t!("Open @Chief"),
                    Icon::Agent,
                    |bench, space, _, cx| bench.open_space_chief(&space, cx),
                ))
                .item(item(
                    t!("Workspace Playbook"),
                    Icon::Home,
                    |bench, space, _, cx| bench.open_space_playbook(&space, cx),
                ));
            if offered {
                popup = popup.item(item(
                    crate::fronts::window_choice(open),
                    Icon::Window,
                    |bench, space, window, cx| {
                        bench.open_scoped(WindowScope::Space(space), window, cx)
                    },
                ));
            }
            popup.separator().item(item(
                t!("Workspace Settings…"),
                Icon::Settings,
                |bench, space, window, cx| {
                    crate::settings::show_workspace(bench, Some(space), window, cx)
                },
            ))
        },
    )
}

/// Calm top-level entry for the active Space's entourage `@Chief` and Space Playbook.
pub(super) fn space_chief_row(
    bench: &Workbench,
    space: &sikemux_view::workspace::SpaceInfo,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let home_id = sikemux_view::workspace::space_home_project_id(&space.id);
    let active = !bench.stage_covered(cx) && bench.strip() == Some(Strip::Project(home_id.clone()));
    let status = bench.this_view().and_then(|view| {
        let key = format!("space-chief:{}", space.id);
        let rolled = view.inbox.projects.get(&home_id)?;
        if rolled.working {
            ui::status_mark(&key, AgentStatus::Working, cx)
        } else if rolled.group == AgentGroup::Blocked {
            ui::status_mark(&key, AgentStatus::Blocked, cx)
        } else if rolled.group == AgentGroup::Done {
            ui::status_mark(&key, AgentStatus::Done, cx)
        } else {
            None
        }
    });
    let offline = (space.org_id.as_deref())
        .and_then(|org| bench.servers.offline(org))
        .map(|server| crate::servers::offline_ring(&space.id, server, cx));
    let detail = match offline {
        Some(_) => t!("offline").to_owned(),
        None => space.name.clone(),
    };
    let status = offline.or(status);
    let space_id_chief = space.id.clone();
    let space_id_playbook = space.id.clone();
    let playbook_btn = IconButton::new(
        SharedString::from(format!("space-playbook-{}", space.id)),
        Icon::Home,
        t!("Workspace Playbook"),
    )
    .small()
    .on_click(cx.listener(move |bench, _, _, cx| {
        cx.stop_propagation();
        bench.open_space_playbook(&space_id_playbook, cx);
    }));
    let row = Row::new(
        SharedString::from(format!("space-chief-{}", space.id)),
        crate::agents::rows::CHIEF.to_owned(),
    )
    .mark(16., ui::chief_mark(15.))
    .quiet()
    .bold(active)
    .chosen(active)
    .detail(detail)
    .status(status)
    .child(div().ml_auto().flex_none().child(playbook_btn))
    .on_click(cx.listener(move |bench, _, _, cx| {
        bench.open_space_chief(&space_id_chief, cx);
    }));
    div()
        .mb(SPACE_1)
        .pb(SPACE_1)
        .border_b(crate::theme::border())
        .border_color(t.border)
        .child(row)
        .into_any_element()
}
