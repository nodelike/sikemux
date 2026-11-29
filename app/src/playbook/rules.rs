//! The Rules page: the rules kept from the person's own words, and apart from them what agents
//! noted while working.

use std::collections::HashSet;

use gpui_kit::{
    AnyElement, Context, Entity, InteractiveElement, IntoElement, ParentElement, SharedString,
    Styled,
};
use sikemux_calls::call;
use sikemux_calls::memory::{MemoryAddParams, MemoryParams, MemoryUpdateParams, NewMemory};
use sikemux_view::chat::{KeptRule, RuleChange};
use sikemux_view::memory::{MoveOffer, Store};
use sikemux_view::playbook::{Entry, Playbook};

use super::said::{self, Action, Moment};
use crate::core::Target;
use crate::icons::Icon;
use crate::settings::rows;
use crate::theme::{self, Tokens, SPACE_1, SPACE_2, SPACE_2H, TEXT_LG, TEXT_XS};
use crate::toast;
use crate::ui::{self, Button, Clicks, Variant};
use crate::workbench::Workbench;

const RECENT_MS: u64 = 24 * 60 * 60 * 1000;

pub(super) fn page(
    playbook: Option<&Playbook>,
    folder: &str,
    revealed: &HashSet<u64>,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> Vec<AnyElement> {
    let Some(playbook) = playbook else {
        return vec![rows::section(
            t!("Yours"),
            None,
            None,
            false,
            rows::note(t!("Reading…"), cx),
            cx,
        )];
    };
    let name = crate::ui::path::file_name(std::path::Path::new(folder));
    let count = |n: usize| (n > 0).then(|| SharedString::from(n.to_string()));
    let group =
        |rules: Vec<&Entry>, empty: &str, cx: &mut Context<Workbench>| match rules.is_empty() {
            true => vec![rows::note(empty, cx)],
            false => (rules.into_iter())
                .map(|rule| row(rule, n!("Undo"), folder, &name, revealed, this, cx))
                .collect::<Vec<_>>(),
        };
    let (project, yours): (Vec<&Entry>, Vec<&Entry>) =
        (playbook.rules.iter()).partition(|rule| rule.store != Store::Personal);
    let (yours_count, project_count) = (count(yours.len()), count(project.len()));
    let org = (project.iter())
        .find(|rule| !rule.shut)
        .and_then(|rule| rule.org.clone());
    let project_about = match &org {
        Some(org) => t!(
            "Every agent on {project} follows these. Teammates at {org} get them too, except the ones marked Only you.",
            project = name,
            org = org
        ),
        None => t!(
            "Every agent on {project} follows these. Kept by Sikemux, never in the repository.",
            project = name
        ),
    };
    let has_project_rules = !project.is_empty();
    let yours = group(
        yours,
        t!("None yet. Tell any agent how you like to work everywhere, and it keeps it as yours."),
        cx,
    );
    let project = group(
        project,
        t!(
            "None yet. Tell any agent how you want things done here, and it keeps it for this project."
        ),
        cx,
    );
    let noted = match playbook.notes.is_empty() {
        true => vec![rows::note(t!("Nothing yet."), cx)],
        false => (playbook.notes.iter())
            .map(|note| row(note, n!("Remove"), folder, &name, revealed, this, cx))
            .collect(),
    };
    vec![
        rows::section(
            t!("Yours"),
            yours_count,
            Some(t!("Kept from your own words. They follow you to every project.").into()),
            false,
            gpui_kit::div().children(yours),
            cx,
        ),
        rows::section_with(
            name.clone(),
            project_count,
            has_project_rules.then(|| project_menu(folder, this, cx)),
            Some(project_about.into()),
            false,
            gpui_kit::div().children(project),
            cx,
        ),
        rows::section(
            t!("Noted by agents"),
            count(playbook.notes.len()),
            Some(
                t!("What agents noticed while working. It guides them, and never widens what they may do.")
                    .into(),
            ),
            false,
            gpui_kit::div().children(noted),
            cx,
        ),
    ]
}

fn project_menu(folder: &str, this: &Entity<Workbench>, cx: &mut Context<Workbench>) -> AnyElement {
    use gpui_kit::component::button::ButtonVariants;
    use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
    let t = Tokens::get(cx).clone();
    let (this, folder) = (this.downgrade(), folder.to_owned());
    gpui_kit::component::button::Button::new("playbook-rules-more")
        .child(ui::icon(Icon::More, 13.).text_color(t.text_secondary))
        .ghost()
        .compact()
        .rounded(crate::theme::radius_2())
        .dropdown_menu_with_anchor(
            gpui_kit::Anchor::TopRight,
            ui::menu(move |popup, _, _| {
                let (this, folder) = (this.clone(), folder.clone());
                popup.item(
                    PopupMenuItem::new(t!("Write into AGENTS.md"))
                        .icon(Icon::File)
                        .on_click(move |_, _, cx| {
                            let _ =
                                this.update(cx, |bench, cx| write_agents_file(bench, &folder, cx));
                        }),
                )
            }),
        )
        .into_any_element()
}

fn write_agents_file(bench: &mut Workbench, folder: &str, cx: &mut Context<Workbench>) {
    let asked = bench
        .target()
        .request_typed::<call::PromoteRules>(MemoryParams {
            project: folder.to_owned(),
        });
    bench.report(
        asked,
        t!("AGENTS.md was not written"),
        |bench, _, cx| {
            bench.notify(
                toast::success(t!("Written into AGENTS.md, uncommitted for you to review")),
                cx,
            )
        },
        cx,
    );
}

/// "just now", "2 min ago" or "3 h ago" for the last day, else the day.
fn when(at: u64) -> String {
    let minutes = crate::ui::time::now_ms().saturating_sub(at) / 60_000;
    match minutes {
        0 => t!("just now").to_owned(),
        1..60 => t!("{minutes} min ago", minutes = minutes),
        60..1440 => t!("{hours} h ago", hours = minutes / 60),
        _ => said::day(at),
    }
}

fn recent(at: u64) -> bool {
    crate::ui::time::now_ms().saturating_sub(at) < RECENT_MS
}

fn store_name(store: Store, project: &str, org: Option<&str>) -> String {
    match (store, org) {
        (Store::Personal, _) => t!("yours").to_owned(),
        (Store::Org, Some(org)) => org.to_owned(),
        _ => project.to_owned(),
    }
}

fn row(
    entry: &Entry,
    undo: &'static str,
    folder: &str,
    project: &str,
    revealed: &HashSet<u64>,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let (id, store, org) = (entry.id, entry.store, entry.org.as_deref());
    let is_revealed = !entry.sensitive || revealed.contains(&id);
    let moved = (entry.moved.as_ref()).filter(|moved| recent(moved.at));
    let new = entry.someone.is_some() && moved.is_none() && recent(entry.learned.at);
    let mut words = Vec::new();
    if entry.sensitive {
        words.push(t!("Sensitive").to_owned());
    }
    if entry.knowledge && entry.learned.agent.is_none() {
        words.push(t!("Note").to_owned());
    }
    if store == Store::Personal && entry.learned.agent.is_some() {
        words.push(t!("Yours").to_owned());
    }
    let refused = entry.refused.as_deref().unwrap_or_default();
    match (&entry.dropped, org) {
        _ if entry.waiting => words.push(t!("Waits for an admin").to_owned()),
        _ if store == Store::Org && entry.refused.is_some() => words.push(t!(
            "Not removed, {why}",
            why = refused.trim_end_matches('.')
        )),
        (_, Some(org)) if entry.refused.is_some() => words.push(t!(
            "Only you, {org} didn't take it: {why}",
            org = org,
            why = refused.trim_end_matches('.')
        )),
        (Some(by), Some(_)) if !by.is_empty() => {
            words.push(t!("Only you, dropped by {by}", by = by))
        }
        (Some(_), Some(_)) => words.push(t!("Only you, dropped by an admin").to_owned()),
        (_, Some(org)) if entry.shut => words.push(t!(
            "Only you, {org}'s vault isn't set up on this computer yet",
            org = org
        )),
        _ if store == Store::Project && org.is_some() => words.push(t!("Only you").to_owned()),
        _ => {}
    }
    let only_you = !entry.waiting && store != Store::Org && org.is_some();
    let writer = |learned: &sikemux_view::memory::Learned| {
        let the_person = learned.agent.is_none() && learned.with.is_none();
        (!(only_you && the_person)).then(|| said::who(learned))
    };
    let who = match &entry.someone {
        Some(someone) => Some(someone.clone()),
        None if entry.left => Some(t!("A former member").to_owned()),
        None if entry.theirs => None,
        None => writer(&entry.learned),
    };
    match moved {
        Some(moved) => {
            words.extend(writer(moved));
            words.push(match (store, org) {
                (Store::Org, Some(org)) => {
                    t!("moved to {org} {when}", org = org, when = when(moved.at))
                }
                _ => t!(
                    "moved from {store} {when}",
                    store = store_name(store.other(), project, org),
                    when = when(moved.at)
                ),
            });
        }
        None if new => {
            words.extend(who);
            words.push(when(entry.learned.at));
            words.push(t!("new").to_owned());
        }
        None => {
            words.extend(who);
            words.push(said::day(entry.learned.at));
        }
    }
    if entry.stale {
        words.push(t!("may no longer hold").to_owned());
    }
    let mut inline = Vec::new();
    if moved.is_some() {
        let (folder, org) = (folder.to_owned(), org.map(str::to_owned));
        let to = store.other();
        inline.push(Action::new(t!("Undo"), move |bench, cx| {
            move_entry(bench, &folder, id, to, org.as_deref(), cx)
        }));
    } else if new {
        let folder = folder.to_owned();
        inline.push(Action::new(t!("Undo"), move |bench, cx| {
            retire(bench, &folder, id, cx)
        }));
    }
    let moment = match entry.learned.agent {
        None => Moment::of(&entry.learned),
        Some(_) => None,
    };
    let words = words.join(" · ");
    let locked = |line: AnyElement| match entry.sensitive {
        true => gpui_kit::div()
            .flex()
            .items_start()
            .gap(SPACE_1)
            .child(
                gpui_kit::div()
                    .flex()
                    .items_center()
                    .h(theme::ui_text(TEXT_LG))
                    .child(ui::icon(Icon::Lock, 10.).text_color(t.text_tertiary)),
            )
            .child(gpui_kit::div().flex_1().min_w_0().child(line))
            .into_any_element(),
        false => line,
    };
    let line = locked(said::resting(
        format!("playbook-rule-{id}"),
        words.clone(),
        moment.clone(),
        inline.clone(),
        this,
        cx,
    ));
    let line_hovered = locked(said::one_line(
        format!("playbook-rule-{id}-hovered"),
        words,
        moment,
        inline,
        this,
        cx,
    ));
    let mut hover = Vec::new();
    let mut moves = Vec::new();
    if moved.is_none() && store != Store::Org && !entry.waiting {
        moves.push(store.other());
        if store == Store::Project && org.is_some() && !entry.shut {
            moves.push(Store::Org);
        }
    }
    if entry.waiting {
        let (folder, this) = (folder.to_owned(), this.clone());
        hover.push(
            Button::new(
                SharedString::from(format!("playbook-take-back-{id}")),
                t!("Take back"),
                Variant::Outline,
            )
            .sized(20., 7., theme::TEXT_2XS_H)
            .on_click(move |_, _, cx| {
                this.update(cx, |bench, cx| take_back(bench, &folder, id, cx))
            })
            .into_any_element(),
        );
    }
    for to in moves {
        let (folder, this) = (folder.to_owned(), this.clone());
        let org = (org.map(str::to_owned)).filter(|_| !(to == Store::Org && entry.asks));
        let asks = (to == Store::Org && entry.asks)
            .then(|| entry.org.clone())
            .flatten();
        hover.push(
            Button::new(
                SharedString::from(format!("playbook-move-{id}-{to:?}")),
                t!(
                    "Move to {store}",
                    store = store_name(to, project, org.as_deref().or(asks.as_deref()))
                ),
                Variant::Outline,
            )
            .icon(Icon::Move)
            .sized(20., 7., theme::TEXT_2XS_H)
            .on_click(move |_, _, cx| {
                this.update(cx, |bench, cx| match &asks {
                    Some(org) => ask_admins(bench, &folder, id, org, cx),
                    None => move_entry(bench, &folder, id, to, org.as_deref(), cx),
                })
            })
            .into_any_element(),
        );
    }
    if entry.sensitive {
        let (folder, this) = (folder.to_owned(), this.clone());
        let label = if is_revealed { t!("Hide") } else { t!("Show") };
        let icon = if is_revealed { Icon::EyeOff } else { Icon::Eye };
        hover.push(
            Button::new(
                SharedString::from(format!("playbook-reveal-{id}")),
                label,
                Variant::Ghost,
            )
            .icon(icon)
            .sized(20., 7., theme::TEXT_2XS_H)
            .on_click(move |_, _, cx| {
                this.update(cx, |bench, cx| bench.toggle_reveal(&folder, id, cx))
            })
            .into_any_element(),
        );
    }
    if !new {
        let (folder, this) = (folder.to_owned(), this.clone());
        hover.push(
            Button::new(
                SharedString::from(format!("playbook-undo-{id}")),
                crate::i18n::tr(undo),
                Variant::Ghost,
            )
            .sized(20., 7., theme::TEXT_2XS_H)
            .on_click(move |_, _, cx| this.update(cx, |bench, cx| retire(bench, &folder, id, cx)))
            .into_any_element(),
        );
    }
    let buttons = gpui_kit::div()
        .flex()
        .flex_none()
        .items_center()
        .gap(SPACE_1)
        .pl(SPACE_2)
        .children(hover);
    let hovered = gpui_kit::div()
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .flex()
        .items_center()
        .h(theme::ui_text(TEXT_LG))
        .opacity(0.)
        .group_hover(said::ROW, |shown| shown.opacity(1.))
        .child(gpui_kit::div().flex_1().min_w_0().child(line_hovered))
        .child(buttons);
    let about = gpui_kit::div()
        .flex()
        .flex_col()
        .child(
            gpui_kit::div()
                .relative()
                .child(
                    gpui_kit::div()
                        .group_hover(said::ROW, |hidden| hidden.opacity(0.))
                        .child(line),
                )
                .child(hovered),
        )
        .children(
            entry
                .offer
                .as_ref()
                .map(|offer| offer_box(entry, offer, folder, project, this, cx)),
        );
    let body = if is_revealed {
        gpui_kit::div()
            .whitespace_normal()
            .child(entry.text.clone())
            .into_any_element()
    } else {
        let (folder, this) = (folder.to_owned(), this.clone());
        gpui_kit::div()
            .id(SharedString::from(format!("playbook-masked-{id}")))
            .flex()
            .items_center()
            .gap(SPACE_1)
            .text_color(t.text_tertiary)
            .child(ui::icon(Icon::Eye, 11.).text_color(t.text_tertiary))
            .child(t!("Private entry — click to reveal"))
            .clicks(move |_, _, cx| {
                this.update(cx, |bench, cx| bench.toggle_reveal(&folder, id, cx))
            })
            .into_any_element()
    };
    rows::row_parts(
        None,
        body,
        Some(about.into_any_element()),
        gpui_kit::div(),
        cx,
    )
    .id(SharedString::from(format!("playbook-entry-{id}")))
    .group(said::ROW)
    .into_any_element()
}

/// The chief's offer under a rule to move it to the other store, with Not now.
fn offer_box(
    entry: &Entry,
    offer: &MoveOffer,
    folder: &str,
    project: &str,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let (id, to) = (entry.id, entry.store.other());
    let said = match offer {
        MoveOffer::AboutHere => t!(
            "Everyone's agents on {project} would follow this too.",
            project = project
        ),
        MoveOffer::SaidElsewhere { elsewhere } => t!(
            "You keep this on {elsewhere} too. As yours, it would follow you to every project.",
            elsewhere = elsewhere
        ),
    };
    let moving = (this.clone(), folder.to_owned());
    let declining = (this.clone(), folder.to_owned());
    gpui_kit::div()
        .mt(SPACE_2)
        .w_full()
        .px(SPACE_2H)
        .py(SPACE_2)
        .flex()
        .flex_col()
        .gap(SPACE_2)
        .rounded(crate::theme::radius_2())
        .border_1()
        .border_color(t.line_soft)
        .bg(t.surface_raised)
        .text_size(crate::theme::ui_text(TEXT_XS))
        .text_color(t.text_secondary)
        .child(
            gpui_kit::div()
                .w_full()
                .child(gpui_kit::div().text_color(t.text_primary).child("@Chief"))
                .child(said),
        )
        .child(
            gpui_kit::div()
                .flex()
                .items_center()
                .gap(SPACE_2)
                .child(
                    Button::new(
                        SharedString::from(format!("playbook-offer-{id}-move")),
                        t!("Move to {store}", store = store_name(to, project, None)),
                        Variant::Outline,
                    )
                    .icon(Icon::Move)
                    .on_click(move |_, _, cx| {
                        let (this, folder) = &moving;
                        this.update(cx, |bench, cx| move_entry(bench, folder, id, to, None, cx))
                    }),
                )
                .child(
                    Button::new(
                        SharedString::from(format!("playbook-offer-{id}-not-now")),
                        t!("Not now"),
                        Variant::Ghost,
                    )
                    .on_click(move |_, _, cx| {
                        let (this, folder) = &declining;
                        this.update(cx, |bench, cx| not_now(bench, folder, id, cx))
                    }),
                ),
        )
        .into_any_element()
}

fn update(project: &str, id: u64) -> MemoryUpdateParams {
    MemoryUpdateParams {
        project: project.to_owned(),
        id,
        text: None,
        wrong: None,
        retire: false,
        about: None,
        check: None,
        drop_check: false,
        goal: None,
        store: None,
        not_now: false,
        kept: false,
        words: None,
        pinned: None,
        supersedes: None,
    }
}

fn moved_toast(to: Store, folder: &str, org: Option<&str>) -> String {
    let project = crate::ui::path::file_name(std::path::Path::new(folder));
    t!("Moved to {store}", store = store_name(to, &project, org))
}

fn move_entry(
    bench: &mut Workbench,
    folder: &str,
    id: u64,
    to: Store,
    org: Option<&str>,
    cx: &mut Context<Workbench>,
) {
    let asked = bench
        .target()
        .request_typed::<call::MemoryUpdate>(MemoryUpdateParams {
            store: Some(to),
            ..update(folder, id)
        });
    let said = moved_toast(to, folder, org);
    bench.report(
        asked,
        t!("It was not moved"),
        move |bench, _, cx| bench.notify(toast::success(said), cx),
        cx,
    );
}

/// Moves an entry to the org's store whose owners and admins approve its rules: it waits on
/// their list, still applying here meanwhile.
fn ask_admins(
    bench: &mut Workbench,
    folder: &str,
    id: u64,
    org: &str,
    cx: &mut Context<Workbench>,
) {
    let asked = bench
        .target()
        .request_typed::<call::MemoryUpdate>(MemoryUpdateParams {
            store: Some(Store::Org),
            ..update(folder, id)
        });
    let said = t!("Sent to {org}'s admins", org = org);
    bench.report(
        asked,
        t!("It was not sent"),
        move |bench, _, cx| bench.notify(toast::success(said), cx),
        cx,
    );
}

/// Takes an entry back off the org's waiting list; it stays in the project's own store.
fn take_back(bench: &mut Workbench, folder: &str, id: u64, cx: &mut Context<Workbench>) {
    let asked = bench
        .target()
        .request_typed::<call::MemoryUpdate>(MemoryUpdateParams {
            store: Some(Store::Project),
            ..update(folder, id)
        });
    bench.report(
        asked,
        t!("It was not taken back"),
        |bench, _, cx| bench.notify(toast::success(t!("Taken back")), cx),
        cx,
    );
}

fn not_now(bench: &mut Workbench, folder: &str, id: u64, cx: &mut Context<Workbench>) {
    let asked = bench
        .target()
        .request_typed::<call::MemoryUpdate>(MemoryUpdateParams {
            not_now: true,
            ..update(folder, id)
        });
    bench.report(
        asked,
        t!("It was not changed"),
        |bench, _, cx| bench.notify(toast::success(t!("Kept where it is")), cx),
        cx,
    );
}

fn retire(bench: &mut Workbench, folder: &str, id: u64, cx: &mut Context<Workbench>) {
    retire_as(bench, update(folder, id), cx);
}

/// Flips a rule or fact kept from a chat line between personal ("Yours") and this project.
pub(crate) fn flip_kept_scope(bench: &mut Workbench, rule: &KeptRule, cx: &mut Context<Workbench>) {
    let to = rule.store.other();
    let asked = bench
        .target()
        .request_typed::<call::MemoryUpdate>(MemoryUpdateParams {
            store: Some(to),
            kept: true,
            words: (!rule.words.is_empty()).then(|| rule.words.clone()),
            ..update(&rule.project, rule.id)
        });
    let said = moved_toast(to, &rule.project, None);
    bench.report(
        asked,
        t!("It was not moved"),
        move |bench, _, cx| bench.notify(toast::success(said), cx),
        cx,
    );
}

/// Retires the rule or fact a chat line says it kept, under whatever number it has now.
pub(crate) fn undo_kept(bench: &mut Workbench, rule: &KeptRule, cx: &mut Context<Workbench>) {
    let kept = MemoryUpdateParams {
        kept: true,
        words: (!rule.words.is_empty()).then(|| rule.words.clone()),
        ..update(&rule.project, rule.id)
    };
    retire_as(bench, kept, cx);
}

fn retire_as(bench: &mut Workbench, entry: MemoryUpdateParams, cx: &mut Context<Workbench>) {
    let asked = bench
        .target()
        .request_typed::<call::MemoryUpdate>(MemoryUpdateParams {
            retire: true,
            ..entry
        });
    bench.report(
        asked,
        t!("It was not removed"),
        |bench, _, cx| bench.notify(toast::success(t!("Removed from the Playbook")), cx),
        cx,
    );
}

/// Brings back a rule of the person's that an agent took off the list or reworded, on the host
/// whose chat said so: kept again in its own words, which brings the set-aside rule back whole,
/// or put back to what it said before.
pub(crate) fn restore(
    bench: &mut Workbench,
    target: &Target,
    line: &RuleChange,
    cx: &mut Context<Workbench>,
) {
    if line.moved {
        let asked = target.request_typed::<call::MemoryUpdate>(MemoryUpdateParams {
            store: Some(line.store.other()),
            kept: true,
            words: Some(line.text.clone()),
            ..update(&line.project, line.rule)
        });
        let back = moved_toast(line.store.other(), &line.project, None);
        bench.report(
            asked,
            t!("It was not moved back"),
            move |bench, _, cx| bench.notify(toast::success(back), cx),
            cx,
        );
        return;
    }
    let failed = t!("It was not brought back");
    let back = |bench: &mut Workbench, _, cx: &mut Context<Workbench>| {
        bench.notify(toast::success(t!("Back in the Playbook")), cx)
    };
    match &line.was {
        Some(was) => {
            let asked = target.request_typed::<call::MemoryUpdate>(MemoryUpdateParams {
                text: Some(was.clone()),
                kept: true,
                words: Some(line.text.clone()),
                ..update(&line.project, line.rule)
            });
            bench.report(asked, failed, back, cx);
        }
        None => {
            let asked = target.request_typed::<call::MemoryAdd>(MemoryAddParams {
                project: line.project.clone(),
                entry: NewMemory::Rule {
                    text: line.text.clone(),
                    goal: None,
                    sensitive: false,
                    store: line.store,
                    pinned: false,
                    supersedes: None,
                },
            });
            bench.report(asked, failed, back, cx);
        }
    }
}
