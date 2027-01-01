mod trust;

use gpui_kit::{
    div, px, AnyElement, App, Context, Entity, FontWeight, IntoElement, ParentElement, Styled,
};
use sikemux_view::playbook::Playbook;
use sikemux_view::teammates::TeammatePresence;
use sikemux_wire::protocol::PermissionMode;

use super::layout::{gutter_group, match_row, nothing_matches, setting_row};
use super::PlaybookTab;
use crate::chat::composer::{mode_icon, mode_label};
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

/// What an agent does on its own in each of a chat's modes, with `default` the one new chats
/// start in.
fn modes(default: PermissionMode) -> Vec<Rule> {
    let rule = |mode: PermissionMode, words: &'static str| Rule {
        icon: mode_icon(mode),
        covers: mode_label(mode),
        words,
        decides: (mode == default).then(|| t!("Default for new chats")),
    };
    vec![
        rule(
            PermissionMode::WorkspaceWrite,
            t!("Asks before every command and file change."),
        ),
        rule(
            PermissionMode::Auto,
            t!("Goes ahead on its own. Asks before publishing, paying, giving access or pushing commits, and refuses dangerous commands."),
        ),
        rule(
            PermissionMode::Bypass,
            t!("Never asks before a command or a file change, and nothing checks them first."),
        ),
    ]
}

/// What the core checks when an agent uses Sikemux's own tools, whatever mode its chat is in.
fn checks() -> Vec<Rule> {
    let person = || Some(t!("A person decides"));
    let never = || Some(t!("Always refused"));
    vec![
        Rule {
            icon: Icon::Globe,
            covers: t!("Sending things out"),
            words: t!("Sending an email, sharing a page, or asking something of another organization."),
            decides: person(),
        },
        Rule {
            icon: Icon::CreditCard,
            covers: t!("Money and access"),
            words: t!("Steps in the browser that look like a payment, a permission screen or a security check."),
            decides: person(),
        },
        Rule {
            icon: Icon::Building,
            covers: t!("Projects and organizations"),
            words: t!("Changing how one is set up."),
            decides: person(),
        },
        Rule {
            icon: Icon::Key,
            covers: t!("Saved passwords"),
            words: t!("Filling one on a site other than the one it was saved for."),
            decides: never(),
        },
        Rule {
            icon: Icon::Lock,
            covers: t!("Between organizations"),
            words: t!("Writing from one organization's work into another's."),
            decides: never(),
        },
        Rule {
            icon: Icon::Warning,
            covers: t!("Commands that can't be undone"),
            words: t!("Wiping a disk, dropping a database or force-pushing main."),
            decides: never(),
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
        + matching(modes(mode(bench)), query).len()
        + trust::count(playbook, query)
        + matching(checks(), query).len()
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

    let mut trust: Vec<AnyElement> = (matching(modes(mode(bench)), query).into_iter())
        .map(|rule| rule_row(rule, cx))
        .collect();
    trust.extend(trust::rows(
        bench, playbook, folder, query, narrow, this, cx,
    ));
    let checked: Vec<AnyElement> = (matching(checks(), query).into_iter())
        .map(|rule| rule_row(rule, cx))
        .collect();
    for (title, desc, rows) in [
        (
            t!("Trust"),
            t!("How much an agent asks is set by its chat's mode."),
            trust,
        ),
        (
            t!("Checked in every mode"),
            t!("When agents use Sikemux's own tools, like email and the browser. YOLO can't skip these."),
            checked,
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
