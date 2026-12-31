//! The tab rail's list of a project's pages.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};

use gpui_kit::component::menu::{ContextMenuExt, PopupMenuItem};
use gpui_kit::{
    canvas, div, px, AnyElement, App, Context, Div, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled,
};
use sikemux_calls::harness::{ListedPage, PageSender, ReceivedKind};

use super::{folder_of, life_words};
use crate::agents::searched;
use crate::agents::{page_body, page_header_with, rail_empty};
use crate::hosts::Place;
use crate::icons::Icon;
use crate::rail::Rail;
use crate::theme::{Tokens, TEXT_2XS};
use crate::ui::{self, Row};
use crate::workbench::{actions, Workbench};

const SECTIONS: usize = 5;

/// The rows each section was last drawn with, in order, and what they were found by.
#[derive(Default)]
pub(crate) struct Arranged {
    by: (Place, String, String),
    sections: [Vec<u64>; SECTIONS],
}

pub(crate) fn page(bench: &Workbench, cx: &mut Context<Workbench>) -> AnyElement {
    let open_library = ui::IconButton::new(
        "pages-open-library",
        Icon::Maximize,
        t!("Open project Library"),
    )
    .small()
    .glyph(13.)
    .on_click(cx.listener(|bench, _, _, cx| bench.show_library(cx)))
    .into_any_element();
    let body = page_body().child(page_header_with(t!("Library"), [open_library], bench, cx));
    let Some(project) = bench.project() else {
        return body
            .child(rail_empty(
                Icon::Presentation,
                t!("No project open"),
                Some((actions::OpenProject::ID, t!("to open one"))),
                cx,
            ))
            .into_any_element();
    };
    let place = bench.place();
    let folder = folder_of(project);
    let listed = bench.pages.listed_in(&place, &folder);
    if !bench.pages.has_listed(&place, &folder) {
        let (this, folder) = (cx.weak_entity(), folder.clone());
        cx.defer(move |cx| {
            let _ = this.update(cx, |bench, cx| {
                let target = bench.target();
                bench.want_pages(&folder, target, cx)
            });
        });
    }
    let words = bench.pages.search.words(cx);
    let found: Vec<&ListedPage> = (listed.into_iter().flatten())
        .filter(|page| {
            searched::holds(
                &format!("{} {} {}", page.title, page.agent, page.id),
                &words,
            )
        })
        .collect();
    let empty = (listed.is_some() && found.is_empty()).then(|| match words.is_empty() {
        true => rail_empty(Icon::Presentation, t!("No artifacts yet"), None, cx),
        false => rail_empty(Icon::Search, t!("No artifact matches"), None, cx),
    });
    let in_front = bench.front_page_id(cx);
    let in_front = in_front.as_deref().map(|id| bench.pages.listed_as(id));
    let open = bench.open_pages(&project.id, cx);
    let sections = partition_sections(found, &open);
    let [from_teammates, pinned, working, shared, recent] =
        arranged(bench, (place, folder, words), sections);
    let mut rows = |pages: Vec<&ListedPage>| {
        (pages.into_iter())
            .map(|page| {
                let chosen = in_front == Some(page.id.as_str());
                let open_on = open.get(&page.id).map(String::as_str);
                row(bench, page, open_on, chosen, cx)
            })
            .collect()
    };
    let sections = [
        (t!("From teammates").into(), rows(from_teammates)),
        (t!("Starred").into(), rows(pinned)),
        (t!("Working").into(), rows(working)),
        (t!("Shared").into(), rows(shared)),
        (t!("Recent").into(), rows(recent)),
    ];
    let listed = searched::list(
        body,
        "pages-scroll",
        &bench.pages.search,
        None,
        empty,
        sections,
        cx,
    );
    let this = cx.weak_entity();
    let drawn_away = canvas(
        |_, _, _| {},
        move |bounds, _, window, cx| {
            if bounds.contains(&window.mouse_position()) {
                return;
            }
            let this = this.clone();
            cx.defer(move |cx| {
                let _ = this.update(cx, |bench, cx| bench.point_at_pages(false, cx));
            });
        },
    )
    .absolute()
    .inset_0();
    div()
        .id("pages-list")
        .size_full()
        .relative()
        .on_hover(cx.listener(|bench, over: &bool, _, cx| bench.point_at_pages(*over, cx)))
        .child(listed)
        .child(drawn_away)
        .into_any_element()
}

impl Workbench {
    /// The pointer came over the list, or left it, when its rows go where they belong now.
    fn point_at_pages(&mut self, over: bool, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.pages.pointed, over) && !over {
            self.redraw_rail(Rail::Agents, cx);
        }
    }
}

fn partition_sections<'a>(
    found: Vec<&'a ListedPage>,
    open: &HashMap<String, String>,
) -> [Vec<&'a ListedPage>; SECTIONS] {
    let (from_teammates, found): (Vec<&ListedPage>, Vec<&ListedPage>) =
        (found.into_iter()).partition(|page| page.from_teammate.is_some() && !page.pinned);
    let (pinned, found): (Vec<&ListedPage>, Vec<&ListedPage>) =
        (found.into_iter()).partition(|page| page.pinned);
    let (working, found): (Vec<&ListedPage>, Vec<&ListedPage>) =
        (found.into_iter()).partition(|page| open.contains_key(&page.id));
    let (shared, going): (Vec<&ListedPage>, Vec<&ListedPage>) =
        (found.into_iter()).partition(|page| page.shared.is_some());
    [from_teammates, pinned, working, shared, going]
}

/// `sections` as they are drawn: existing rows stay where they were while the pointer is over
/// them so nothing jumps under it, while newly arrived artifacts append at the end of their
/// section so they are never hidden if hover lingers.
fn arranged<'a>(
    bench: &Workbench,
    by: (Place, String, String),
    sections: [Vec<&'a ListedPage>; SECTIONS],
) -> [Vec<&'a ListedPage>; SECTIONS] {
    let mut drawn = bench.pages.arranged.borrow_mut();
    let keys = sections
        .each_ref()
        .map(|pages| pages.iter().map(|page| key(page)).collect::<Vec<u64>>());
    let held = bench.pages.pointed && drawn.by == by;
    if !held || drawn.sections.iter().all(Vec::is_empty) {
        *drawn = Arranged { by, sections: keys };
        return sections;
    }
    let found: HashMap<u64, &ListedPage> = (keys
        .iter()
        .flatten()
        .copied()
        .zip(sections.iter().flatten().copied()))
    .collect();
    let mut kept_keys: std::collections::HashSet<u64> = std::collections::HashSet::new();
    let mut out = (drawn.sections.each_ref()).map(|section_keys| {
        section_keys
            .iter()
            .filter_map(|k| {
                let page = found.get(k).copied()?;
                kept_keys.insert(*k);
                Some(page)
            })
            .collect::<Vec<_>>()
    });
    for (target, section) in out.iter_mut().zip(sections) {
        for page in section {
            let k = key(page);
            if kept_keys.insert(k) {
                target.push(page);
            }
        }
    }
    out
}

/// The same for every version of a page.
fn key(page: &ListedPage) -> u64 {
    let mut hasher = DefaultHasher::new();
    match super::artifact_group_key(page) {
        Some(group) => group.hash(&mut hasher),
        None => page.id.hash(&mut hasher),
    }
    hasher.finish()
}

fn received_icon(kind: ReceivedKind) -> Icon {
    match kind {
        ReceivedKind::Artifact => Icon::Presentation,
        ReceivedKind::Chat => Icon::Message,
        ReceivedKind::Screenshot => Icon::Image,
    }
}

pub(super) fn sender_face(sender: &PageSender, bench: &Workbench, cx: &App) -> Div {
    div()
        .size(px(16.))
        .rounded_full()
        .overflow_hidden()
        .flex_none()
        .child(crate::task_list::face(&sender.person, 16., &bench.asks, cx))
}

pub(super) fn unread_dot(sender: &PageSender, t: &Tokens) -> Option<Div> {
    (sender.unread).then(|| div().size(px(6.)).rounded_full().bg(t.accent).flex_none())
}

fn row(
    bench: &Workbench,
    page: &ListedPage,
    open_on: Option<&str>,
    chosen: bool,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let stays = match (&page.from_teammate, &page.shared) {
        (Some(sender), _) => ui::time::age(sender.received_at),
        (None, Some(_)) => t!("shared").to_owned(),
        (None, None) => life_words(page.life, page.shown_at),
    };
    let ink = match (open_on.is_some(), page.pinned) {
        (_, true) => t.warn,
        (true, false) => t.accent,
        (false, false) => t.text_tertiary,
    };
    let mark = match &page.from_teammate {
        Some(sender) if !page.pinned => received_icon(sender.kind),
        _ if page.pinned => Icon::StarFill,
        _ => Icon::Presentation,
    };
    let sender_avatar = (page.from_teammate.as_ref()).map(|sender| sender_face(sender, bench, cx));
    let unread_dot = (page.from_teammate.as_ref()).and_then(|sender| unread_dot(sender, &t));
    let (id, open_on) = (page.id.clone(), open_on.map(str::to_owned));
    let page_for_click = page.clone();
    let (menu_id, pinned, bench_menu) = (page.id.clone(), page.pinned, cx.weak_entity());
    div()
        .child(
            Row::new(
                SharedString::from(format!("page-{}", page.id)),
                page.title.clone(),
            )
            .mark(22., ui::icon(mark, 15.).text_color(ink))
            .compact(bench.rail_compact())
            .chosen(chosen)
            .children(sender_avatar)
            .child(
                ui::mono(stays, TEXT_2XS, cx)
                    .flex_none()
                    .whitespace_nowrap(),
            )
            .children(unread_dot)
            .on_click(cx.listener(
                move |bench, event: &gpui_kit::ClickEvent, window, cx| {
                    if page_for_click.from_teammate.is_some() {
                        bench.open_received_item(page_for_click.clone(), window, cx);
                        return;
                    }
                    let (at, front) = (bench.target(), bench.front_agent());
                    let agent = open_on.clone().or(front.map(|(.., agent)| agent));
                    let pin = event.modifiers().platform || event.modifiers().control;
                    bench.open_page_with(&id, agent.as_deref(), at, pin, cx)
                },
            )),
        )
        .context_menu(ui::menu(move |popup, _, _| {
            let (bench_pin, pin_id) = (bench_menu.clone(), menu_id.clone());
            let (label, icon) = if pinned {
                (t!("Unstar"), Icon::StarFill)
            } else {
                (t!("Star"), Icon::Star)
            };
            popup.item(
                PopupMenuItem::new(label)
                    .icon(icon)
                    .on_click(move |_, _, cx| {
                        let _ =
                            bench_pin.update(cx, |bench, cx| bench.pin_page(&pin_id, !pinned, cx));
                    }),
            )
        }))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use sikemux_calls::harness::{PageLife, PageShare};

    fn sample(
        id: &str,
        title: &str,
        pinned: bool,
        life: PageLife,
        shared: bool,
        shown_at: u64,
    ) -> ListedPage {
        ListedPage {
            id: id.to_owned(),
            title: title.to_owned(),
            project: "/proj/sikemux".to_owned(),
            agent: "@Hayasaka".to_owned(),
            agent_id: "agent-hayasaka".to_owned(),
            shown_at,
            version: 1,
            versions: 1,
            latest_id: id.to_owned(),
            pinned,
            life,
            shared: shared.then(|| PageShare {
                url: "https://sikemux.com/p/test".to_owned(),
                expires_at: shown_at + 1000,
                anyone: true,
                problem: None,
                access_level: None,
                org_id: None,
                project_id: None,
            }),
            from_teammate: None,
            kind: String::new(),
            is_stale: false,
            derived_from: Vec::new(),
        }
    }

    #[test]
    fn pinned_artifacts_appear_first_followed_by_working_shared_and_recent() {
        let pinned_open = sample(
            "3626a1c01bc04badb3b02e69eb3af812",
            "Multiplayer Multi-Agent Scale Benchmark",
            true,
            PageLife::Kept,
            false,
            300,
        );
        let open_working = sample(
            "ad6ecfe630924d5a876c16a107d6e051",
            "Dreaming in the Playbook: three directions",
            false,
            PageLife::Kept,
            false,
            500,
        );
        let shared_page = sample(
            "78f0690063d44ce4b989c33f8dd45378",
            "Anthropic Antique",
            false,
            PageLife::Kept,
            true,
            400,
        );
        let recent_ordinary = sample(
            "2a0105f4c5724cdeb7df1eb8c300fb2e",
            "Digest 30 Nov",
            false,
            PageLife::Kept,
            false,
            200,
        );
        let with_call = sample(
            "981f1e56dc57458da467ffb8f9dad21f",
            "Composer model + effort picker",
            false,
            PageLife::Kept,
            false,
            100,
        );

        let all = vec![
            &pinned_open,
            &open_working,
            &shared_page,
            &recent_ordinary,
            &with_call,
        ];
        let mut open = HashMap::new();
        open.insert(pinned_open.id.clone(), "agent-chief".to_owned());
        open.insert(open_working.id.clone(), "agent-chief".to_owned());

        let [_from_teammates, pinned_section, working, shared, recent_section] =
            partition_sections(all, &open);

        assert_eq!(
            pinned_section
                .iter()
                .map(|p| p.id.as_str())
                .collect::<Vec<_>>(),
            vec![pinned_open.id.as_str()]
        );
        assert_eq!(
            working.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
            vec![open_working.id.as_str()]
        );
        assert_eq!(
            shared.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
            vec![shared_page.id.as_str()]
        );
        assert_eq!(
            recent_section
                .iter()
                .map(|p| p.id.as_str())
                .collect::<Vec<_>>(),
            vec![recent_ordinary.id.as_str(), with_call.id.as_str()]
        );
    }
}
