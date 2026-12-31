mod trust;

use gpui_kit::{
    div, px, AnyElement, App, Context, Entity, FontWeight, IntoElement, ParentElement, Styled,
};
use sikemux_view::playbook::Playbook;
use sikemux_view::teammates::TeammatePresence;
use sikemux_wire::protocol::PermissionMode;

use super::layout::{gutter_group, match_row, nothing_matches, setting_row};
use super::PlaybookTab;
use crate::icons::Icon;
use crate::theme::{self, Tokens, SPACE_2H, TEXT_SM, TEXT_XS, TEXT_XS_H};
use crate::ui::{self, Button, Variant};
use crate::workbench::Workbench;

/// A line of the trust rules: what it covers, in a few words then a sentence, and who decides.
struct Rule {
    icon: Icon,
    covers: &'static str,
    words: &'static str,
    decides: Option<&'static str>,
}

/// Inside the team it depends on `mode`, the one new chats start in.
fn zones(mode: PermissionMode) -> Vec<Rule> {
    vec![
        Rule {
            icon: Icon::Users,
            covers: t!("Inside your team"),
            words: t!("Agents read, write, run commands and hand work to each other. A chat in Safe mode asks before it acts."),
            decides: Some(match mode {
                PermissionMode::WorkspaceWrite => t!("Asks first"),
                PermissionMode::Auto | PermissionMode::Bypass => t!("No need to ask"),
            }),
        },
        Rule {
            icon: Icon::LogOut,
            covers: t!("Leaving your team"),
            words: t!("Nothing goes out, goes live or gets paid for until someone here agrees."),
            decides: Some(t!("A person says yes")),
        },
    ]
}

fn exits() -> Vec<Rule> {
    vec![
        Rule {
            icon: Icon::Globe,
            covers: t!("The outside world"),
            words: t!("Sending a message, a file or a post to anyone who isn't on your team."),
            decides: None,
        },
        Rule {
            icon: Icon::CreditCard,
            covers: t!("Live systems, money, and no way back"),
            words: t!("Changing what customers use, spending money, or deleting something for good."),
            decides: None,
        },
        Rule {
            icon: Icon::Building,
            covers: t!("Between organizations, or personal and work"),
            words: t!("Taking a secret or a file from one side to the other."),
            decides: None,
        },
        Rule {
            icon: Icon::Key,
            covers: t!("Passwords and devices"),
            words: t!("Using a saved password anywhere but the exact site it was saved for. A device you removed gets nothing, and commands that wreck a host never run."),
            decides: None,
        },
    ]
}

fn matching(rules: Vec<Rule>, query: &str) -> Vec<Rule> {
    (rules.into_iter())
        .filter(|rule| {
            let decides = rule.decides.unwrap_or_default();
            let hay = format!("trust safety {} {} {decides}", rule.covers, rule.words);
            match_row(query, &hay.to_lowercase())
        })
        .collect()
}

fn mode(bench: &Workbench) -> PermissionMode {
    (bench.this_view()).map_or_else(PermissionMode::default, |view| {
        view.workspace.permission_mode
    })
}

/// The teammates of the project's organization that match `query`.
fn people<'a>(
    bench: &'a Workbench,
    folder: &str,
    query: &str,
    cx: &'a App,
) -> Vec<&'a TeammatePresence> {
    (bench.project_at(folder))
        .and_then(|project| crate::org_projects::org_of(bench, project))
        .and_then(|(org, _)| bench.team.read(cx).presence_in(org))
        .into_iter()
        .flat_map(|presence| &presence.people)
        .filter(|teammate| {
            match_row(
                query,
                &format!("people team {}", teammate.person.name).to_lowercase(),
            )
        })
        .collect()
}

pub(super) fn filter_count(
    bench: &Workbench,
    playbook: Option<&Playbook>,
    folder: &str,
    query: &str,
    cx: &App,
) -> usize {
    people(bench, folder, query, cx).len()
        + matching(zones(mode(bench)), query).len()
        + trust::count(playbook, query)
        + matching(exits(), query).len()
}

/// The Team & Safety tab: who is in the project, and when an agent needs a person's yes.
pub(super) fn page(
    bench: &Workbench,
    settings: &PlaybookTab,
    playbook: Option<&Playbook>,
    folder: &str,
    query: &str,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> Vec<AnyElement> {
    let (wide, narrow) = (settings.wide_gutter(), !settings.wide_rows());
    let project = bench.project_at(folder);
    let org = project.and_then(|project| crate::org_projects::org_of(bench, project));
    let mut groups = Vec::new();

    let people = people(bench, folder, query, cx);
    let sharing = match_row(
        query,
        "organization team shared publish link archive disconnect keep local",
    );
    let mut rows = Vec::new();
    if let Some(project) = project.filter(|_| sharing) {
        rows.push(match crate::org_sharing::setting(bench, project, this) {
            Some((standing, control)) => setting_row(standing, None, false, narrow, control, cx),
            None => plain_words(t!("Only you work here."), cx),
        });
    }
    rows.extend(
        (people.iter()).map(|teammate| crate::team_presence::standing(teammate, bench, cx)),
    );
    if !rows.is_empty() {
        let this = this.clone();
        let action = org.map(|_| {
            Button::new(
                "playbook-team-settings",
                t!("Team settings"),
                Variant::Outline,
            )
            .sized(24., 9., TEXT_XS)
            .over_art()
            .on_click(move |_, window, cx| {
                this.update(cx, |bench, cx| {
                    crate::settings::open(bench, crate::settings::Page::Team, window, cx)
                })
            })
            .into_any_element()
        });
        let desc = match org {
            Some((_, org)) => t!("Your teammates in {org}.", org = org),
            None => t!("Who works in this project.").to_owned(),
        };
        let count = (!people.is_empty()).then(|| people.len().to_string().into());
        groups.push(gutter_group(
            t!("People"),
            count,
            &desc,
            action,
            rows,
            wide,
            true,
            cx,
        ));
    }

    let mut trust: Vec<AnyElement> = (matching(zones(mode(bench)), query).into_iter())
        .map(|rule| rule_row(rule, cx))
        .collect();
    trust.extend(trust::rows(
        bench, playbook, folder, query, narrow, this, cx,
    ));
    let always: Vec<AnyElement> = (matching(exits(), query).into_iter())
        .map(|rule| rule_row(rule, cx))
        .collect();
    for (title, desc, rows) in [
        (
            t!("Trust"),
            t!("When agents go ahead, and when a person decides."),
            trust,
        ),
        (
            t!("Always asks"),
            t!("The only times an agent must stop and ask, whatever mode its chat is in."),
            always,
        ),
    ] {
        if rows.is_empty() {
            continue;
        }
        groups.push(gutter_group(
            title,
            None,
            desc,
            None,
            rows,
            wide,
            groups.is_empty(),
            cx,
        ));
    }

    if let Some(project) = project.filter(|_| query.is_empty()) {
        let strip = crate::org_sharing::strip(bench, project, this, cx);
        groups.splice(
            0..0,
            strip.map(|strip| div().mb(px(14.)).child(strip).into_any_element()),
        );
    }

    if groups.is_empty() {
        groups.push(nothing_matches(t!("Team & Safety"), query, cx));
    }
    groups
}

/// A rule: its few words over the sentence that explains them, and who decides at the end.
fn rule_row(rule: Rule, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    div()
        .w_full()
        .min_w_0()
        .px(px(10.))
        .py(px(9.))
        .flex()
        .gap(SPACE_2H)
        .child(
            div()
                .h(theme::ui_text(18.))
                .flex()
                .flex_none()
                .items_center()
                .child(ui::icon(rule.icon, 14.).text_color(t.icon_quiet)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .text_size(theme::ui_text(TEXT_SM))
                        .line_height(theme::ui_text(18.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.text_primary)
                        .child(rule.covers),
                )
                .child(
                    div()
                        .text_size(theme::ui_text(TEXT_XS_H))
                        .line_height(theme::ui_text(18.))
                        .text_color(t.text_tertiary)
                        .child(rule.words),
                ),
        )
        .children(rule.decides.map(|decides| {
            div()
                .flex_none()
                .text_size(theme::ui_text(TEXT_XS_H))
                .line_height(theme::ui_text(18.))
                .text_color(t.text_secondary)
                .child(decides)
        }))
        .into_any_element()
}

fn plain_words(words: &'static str, cx: &App) -> AnyElement {
    div()
        .px(px(10.))
        .py(px(7.))
        .text_size(theme::ui_text(TEXT_XS_H))
        .text_color(Tokens::get(cx).text_tertiary)
        .child(words)
        .into_any_element()
}
