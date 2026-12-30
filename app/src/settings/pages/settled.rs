//! The chats archived out of the rail's main list on the host in front, to find and restore.

use gpui_kit::component::input::InputState;
use gpui_kit::{
    div, AnyElement, App, AppContext, Context, Entity, IntoElement, ParentElement, SharedString,
    Styled, Subscription, Window,
};
use sikemux_view::inbox::AgentShown;

use crate::icons::Icon;
use crate::settings::index::Page::Agents;
use crate::settings::index::{section, within, Entry, Sub};
use crate::settings::rows;
use crate::theme::{SPACE_2, SPACE_4};
use crate::ui;
use crate::workbench::Workbench;

/// What a search finds on this page.
pub(in crate::settings) const ENTRIES: &[Entry] = &[within(
    Sub::Archived,
    section(
        Agents,
        "Archived",
        "archived chats settled archive hidden done restore unsettle snooze",
    ),
)];

pub struct Fields {
    filter: Entity<InputState>,
    _typing: Subscription,
}

pub(super) fn make(bench: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>) {
    let filter = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Find an archived chat")));
    let typing = super::follow_typing(bench, &filter, cx);
    let fields = Fields {
        filter,
        _typing: typing,
    };
    super::change_pages(bench, cx, |pages, _| pages.settled = Some(fields));
}

fn archived(bench: &Workbench) -> impl Iterator<Item = &AgentShown> {
    bench
        .shown()
        .into_iter()
        .flat_map(|view| view.inbox.agents.iter().chain(&view.inbox.kept))
        .filter(|agent| agent.settled_at.is_some())
}

/// How many chats are archived on the host in front.
pub(in crate::settings) fn count(bench: &Workbench) -> usize {
    archived(bench).count()
}

/// Its agent's name, its project and when it was archived.
fn about(agent: &AgentShown) -> SharedString {
    let when = agent.settled_at.map(ui::time::ago);
    (agent.name.as_ref().map(|name| format!("@{name}")))
        .into_iter()
        .chain(agent.project_name.clone())
        .chain(when)
        .collect::<Vec<_>>()
        .join(" · ")
        .into()
}

fn restore(agent: &AgentShown, this: &Entity<Workbench>) -> AnyElement {
    let (restoring, id) = (this.clone(), agent.agent_id.clone());
    ui::Button::new(
        SharedString::from(format!("restore-{}", agent.agent_id)),
        t!("Restore"),
        ui::Variant::Outline,
    )
    .on_click(move |_, _, cx| {
        restoring.update(cx, |bench, cx| {
            let place = bench.place();
            bench.settle_agents(&place, vec![id.clone()], false, cx)
        })
    })
    .into_any_element()
}

pub fn render(
    bench: &Workbench,
    pages: &super::State,
    lit: &dyn Fn(&str) -> bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> Vec<AnyElement> {
    let Some(fields) = &pages.settled else {
        return Vec::new();
    };
    let query = fields.filter.read(cx).value().trim().to_lowercase();
    let any = archived(bench).next().is_some();
    let mut found: Vec<&AgentShown> = archived(bench)
        .filter(|agent| {
            agent.title.to_lowercase().contains(&query)
                || agent
                    .name
                    .as_ref()
                    .is_some_and(|name| name.to_lowercase().contains(&query))
        })
        .collect();
    sikemux_base::sort::by_key(&mut found, |agent| std::cmp::Reverse(agent.settled_at));
    if !any {
        return vec![rows::note(t!("Nothing is archived."), cx)];
    }
    let field = div()
        .px(SPACE_4)
        .pb(SPACE_2)
        .child(ui::Field::new(&fields.filter).icon(Icon::Search));
    let listed = found.iter().map(|agent| {
        let mark = ui::agent_mark(
            &agent.agent_id,
            &agent.cli,
            agent.face.as_ref(),
            agent.group,
            16.,
            cx,
        );
        rows::row_with(
            Some(mark),
            agent.title.clone(),
            Some(about(agent)),
            restore(agent, this),
            cx,
        )
    });
    let body = div().child(field).children(listed).children(
        found
            .is_empty()
            .then(|| rows::note(t!("No archived chat matches."), cx)),
    );
    vec![
        rows::section(
            n!("Archived"),
            Some(found.len().to_string().into()),
            None,
            lit("Archived"),
            body,
            cx,
        ),
        rows::note(
            t!("A chat comes back by itself when its agent asks you something, or when you write to it."),
            cx,
        ),
    ]
}
