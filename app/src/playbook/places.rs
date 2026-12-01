//! The Places page: the project's production places with how much agents may do at each,
//! the places that aren't production, and what agents sent out that nothing could place.

use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, Context, Entity, InteractiveElement, IntoElement, ParentElement,
    SharedString, Styled,
};
use sikemux_calls::call;
use sikemux_calls::places::{
    AddPlaceParams, PlaceLevelParams, PlacesParams, RevokeTargetParams, SeenParams, TrustAllParams,
};
use sikemux_view::places::{
    AllowedTarget, Level, Place, PlaceKind, PlaceStats, Places, Recognise, Seen,
};
use sikemux_view::playbook::Playbook;

use super::said::{self, Action, Moment};
use super::PlaybookTab;
use crate::chat::link::service_mark;
use crate::icons::Icon;
use crate::settings::rows;
use crate::theme::{Tokens, SPACE_1H, SPACE_2};
use crate::toast;
use crate::ui::{self, select, Button, Field, Pick, Variant};
use crate::workbench::Workbench;

const LEVELS: [(Level, &str, &str, &str); 3] = [
    (
        Level::Yours,
        "yours",
        n!("Yours"),
        n!("Agents ship there and report after"),
    ),
    (
        Level::TellMe,
        "tellMe",
        n!("Tell me"),
        n!("Agents ship, and tell you the moment they do"),
    ),
    (
        Level::Mine,
        "mine",
        n!("Mine"),
        n!("Agents prepare it, and you say yes on an ask"),
    ),
];

/// What a place the person adds is recognised by, as the form offers it.
const FACTS: [(&str, &str); 7] = [
    (n!("A website"), "https://hooks.example.com"),
    (n!("A command"), "pnpm deploy:prod"),
    (n!("A Kubernetes context"), "prod-eu"),
    (n!("An AWS profile"), "production"),
    (n!("A Terraform workspace"), "prod"),
    (n!("A Rundeck job"), "prod/deploy-*"),
    (n!("A package registry"), "npm"),
];

/// The production places, which the tab's list counts.
pub(super) fn production(places: &Places) -> usize {
    places
        .places
        .iter()
        .filter(|place| place.production)
        .count()
}

pub(super) fn page(
    settings: &PlaybookTab,
    playbook: Option<&Playbook>,
    folder: &str,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> Vec<AnyElement> {
    let Some(playbook) = playbook else {
        return vec![rows::section(
            t!("Production places"),
            None,
            None,
            false,
            rows::note(t!("Reading…"), cx),
            cx,
        )];
    };
    let places = &playbook.places;
    let (production, other): (Vec<&Place>, Vec<&Place>) =
        places.places.iter().partition(|place| place.production);
    let confirmed = places.confirmed;
    let mut listed: Vec<AnyElement> = vec![trust_all_row(places.trust_all, folder, this, cx)];
    match production.is_empty() {
        true => listed.push(rows::note(
            t!("None found. Tell any agent where the project ships, or add it here."),
            cx,
        )),
        false => listed.extend(
            production
                .iter()
                .map(|place| place_row(place, confirmed.is_some(), folder, this, cx)),
        ),
    }
    if settings.adding.is_some() {
        listed.push(add_form(settings, folder, this, cx));
    }
    let (meta, sub) = match confirmed {
        Some(at) => (
            t!(
                "{count} · you confirmed the list on {day}",
                count = production.len(),
                day = said::day(at)
            ),
            t!("Agents run everything else. A change to one of these waits for your yes on an ask, unless its level says otherwise.").to_owned(),
        ),
        None => (
            t!("found by Sikemux, not confirmed yet").to_owned(),
            unconfirmed_words(&production),
        ),
    };
    if confirmed.is_none() {
        listed.push(confirm_foot(settings.adding.is_some(), folder, this, cx));
    }
    let add = (confirmed.is_some() && settings.adding.is_none())
        .then(|| add_button(folder, Variant::Ghost, this).into_any_element());
    let mut page = vec![rows::section_with(
        t!("Production places"),
        Some(meta.into()),
        add,
        Some(sub.into()),
        false,
        div().children(listed),
        cx,
    )];
    if !places.allowed_targets.is_empty() {
        page.push(allowed_targets_section(
            &places.allowed_targets,
            folder,
            this,
            cx,
        ));
    }
    if !other.is_empty() {
        page.push(rows::section(
            t!("Other places"),
            None,
            None,
            false,
            div().children(other.iter().map(|place| other_row(place, cx))),
            cx,
        ));
    }
    page.push(seen_section(places, folder, this, cx));
    page
}

/// What the list was read from, and that it waits until the person confirms it.
fn unconfirmed_words(production: &[&Place]) -> String {
    let mut sources: Vec<&str> = Vec::new();
    for found in production
        .iter()
        .filter_map(|place| place.found_in.as_deref())
    {
        if !sources.contains(&found) {
            sources.push(found);
        }
    }
    let read = match sources.split_last() {
        None => None,
        Some((last, [])) => Some(t!("Read from {source}.", source = last)),
        Some((last, rest)) => Some(t!(
            "Read from {sources} and {last}.",
            sources = rest.join(", "),
            last = last
        )),
    };
    let waits = match production.len() {
        0 => {
            return t!("Until you confirm, a change to any place found waits for your yes.")
                .to_owned()
        }
        1 => t!("Until you confirm, a change to it waits for your yes."),
        2 => t!("Until you confirm, a change to either waits for your yes."),
        _ => t!("Until you confirm, a change to any of them waits for your yes."),
    };
    match read {
        Some(read) => format!("{read} {waits}"),
        None => waits.to_owned(),
    }
}

fn place_row(
    place: &Place,
    confirmed: bool,
    folder: &str,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let word = level_word(place.level);
    let under = match &place.said_by {
        Some(said_by) => {
            let day = said::day(said_by.at);
            let words = match (&said_by.with, place.said_from.as_deref()) {
                (Some(with), _) => t!(
                    "{level}, since you said so in chat with {name} on {day}",
                    level = word,
                    name = said::at_name(with.name.as_deref()),
                    day = day
                ),
                (None, Some(from)) if from.starts_with("a ") => t!(
                    "{level}, since you said so on {place} on {day}",
                    level = word,
                    place = from,
                    day = day
                ),
                (None, Some(from)) => t!(
                    "{level}, since you said so in {place} on {day}",
                    level = word,
                    place = from,
                    day = day
                ),
                (None, None) => t!(
                    "{level}, since you said so on {day}",
                    level = word,
                    day = day
                ),
            };
            let undo = place.was.map(|was| {
                let (folder, id) = (folder.to_owned(), place.id.clone());
                Action::new(t!("Undo"), move |bench, cx| {
                    set_level(bench, &folder, &id, was, cx)
                })
            });
            said::line(
                format!("playbook-place-{}", place.id),
                words,
                Moment::of(said_by),
                undo.into_iter().collect(),
                this,
                cx,
            )
        }
        None => about(found_words(place), cx),
    };
    rows::row_parts(
        Some(mark(place, cx)),
        place.name.clone(),
        Some(under),
        level_select(place, confirmed, folder, this, cx),
        cx,
    )
    .id(SharedString::from(format!(
        "playbook-place-row-{}",
        place.id
    )))
    .into_any_element()
}

/// Where the place was found and how its calls went: "Found in vercel.json · 5 calls, all 5
/// answered as picked".
fn found_words(place: &Place) -> String {
    let found = place.found_in.as_ref().map_or_else(
        || t!("Added by you").to_owned(),
        |found| t!("Found in {file}", file = found),
    );
    match calls_words(&place.stats) {
        Some(calls) => format!("{found} · {calls}"),
        None => found,
    }
}

fn calls_words(stats: &PlaceStats) -> Option<String> {
    let (asked, picked, overruled) = (stats.asked, stats.as_picked, stats.overruled);
    Some(match asked {
        0 => return None,
        1 if picked == 1 => t!("1 ask, answered as picked").to_owned(),
        1 if overruled == 1 => t!("1 ask, answered against the pick").to_owned(),
        1 => t!("1 ask").to_owned(),
        _ if picked == asked => t!(
            "{asked} asks, all {asked} answered as picked",
            asked = asked
        ),
        _ => t!(
            "{asked} asks, {picked} answered as picked",
            asked = asked,
            picked = picked
        ),
    })
}

fn about(words: String, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    div()
        .text_size(crate::theme::ui_text(crate::theme::TEXT_2XS_H))
        .line_height(crate::theme::ui_text(crate::theme::TEXT_LG))
        .text_color(t.text_tertiary)
        .child(words)
        .into_any_element()
}

fn level_word(level: Level) -> &'static str {
    LEVELS
        .iter()
        .find(|(each, ..)| *each == level)
        .map_or(t!("Mine"), |(_, _, word, _)| crate::i18n::tr(word))
}

/// The place's level as a word, whose menu says what each level lets agents do.
fn level_select(
    place: &Place,
    confirmed: bool,
    folder: &str,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let shown = match confirmed || place.said_by.is_some() {
        true => place.level,
        false => Level::Mine,
    };
    let chosen = LEVELS
        .iter()
        .find(|(level, ..)| *level == shown)
        .map(|(_, key, ..)| SharedString::from(*key));
    let (this, folder, id) = (this.clone(), folder.to_owned(), place.id.clone());
    select(
        SharedString::from(format!("playbook-place-level-{}", place.id)),
        level_word(shown),
        LEVELS
            .iter()
            .map(|(_, key, word, hint)| {
                Pick::new(*key, crate::i18n::tr(word)).hint(crate::i18n::tr(hint))
            })
            .collect(),
        chosen,
        false,
        move |key, _, cx| {
            let Some((level, ..)) = LEVELS.iter().find(|(_, each, ..)| *each == key.as_ref())
            else {
                return;
            };
            let (folder, id, level) = (folder.clone(), id.clone(), *level);
            this.update(cx, |bench, cx| set_level(bench, &folder, &id, level, cx));
        },
        cx,
    )
}

fn set_level(
    bench: &mut Workbench,
    folder: &str,
    place: &str,
    level: Level,
    cx: &mut Context<Workbench>,
) {
    let asked = bench
        .target()
        .request_typed::<call::SetPlaceLevel>(PlaceLevelParams {
            project: folder.to_owned(),
            place: place.to_owned(),
            level,
        });
    let folder = folder.to_owned();
    bench.report(
        asked,
        t!("The level was not changed"),
        move |bench, _, cx| bench.reload_playbook(&folder, cx),
        cx,
    );
}

fn trust_all_row(
    trust_all: bool,
    folder: &str,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let this = this.clone();
    let folder = folder.to_owned();
    rows::row(
        t!("Trust all places in this project"),
        Some(t!(
            "Agents change any production place here without asking. YOLO mode never asks in this project."
        )),
        Switch::new("playbook-trust-all")
            .checked(trust_all)
            .on_change(move |on: &bool, _, cx| {
                let (folder, on) = (folder.clone(), *on);
                this.update(cx, |bench, cx| set_trust_all(bench, &folder, on, cx));
            }),
        cx,
    )
    .into_any_element()
}

fn set_trust_all(
    bench: &mut Workbench,
    folder: &str,
    trust_all: bool,
    cx: &mut Context<Workbench>,
) {
    let asked = bench
        .target()
        .request_typed::<call::SetTrustAll>(TrustAllParams {
            project: folder.to_owned(),
            trust_all,
        });
    let folder = folder.to_owned();
    bench.report(
        asked,
        t!("Trust all places was not changed"),
        move |bench, _, cx| {
            let msg = match trust_all {
                true => t!("All places in this project trusted"),
                false => t!("Production places ask again"),
            };
            bench.notify(toast::success(msg), cx);
            bench.reload_playbook(&folder, cx);
        },
        cx,
    );
}

fn allowed_targets_section(
    targets: &[AllowedTarget],
    folder: &str,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let rows = targets.iter().map(|target| {
        let (this, folder, key) = (this.clone(), folder.to_owned(), target.key.clone());
        let detail = match (&target.place, &target.said_by) {
            (Some(place), Some(said_by)) => t!(
                "Allowed on {place} on {day}",
                place = place,
                day = said::day(said_by.at)
            ),
            (Some(place), None) => t!("Allowed on {place}", place = place),
            (None, Some(said_by)) => t!("Allowed on {day}", day = said::day(said_by.at)),
            (None, None) => t!("Runs without asking").to_owned(),
        };
        rows::row_with(
            None,
            target.label.clone(),
            Some(detail.into()),
            Button::new(
                SharedString::from(format!("playbook-revoke-target-{}", target.key)),
                t!("Revoke"),
                Variant::Ghost,
            )
            .on_click(move |_, _, cx| {
                let (folder, key) = (folder.clone(), key.clone());
                this.update(cx, |bench, cx| revoke_target(bench, &folder, &key, cx));
            }),
            cx,
        )
        .into_any_element()
    });
    rows::section(
        t!("Always allowed"),
        Some(SharedString::from(targets.len().to_string())),
        Some(
            t!("Specific targets allowed from a gate card. Other targets and releases still ask.")
                .into(),
        ),
        false,
        div().children(rows),
        cx,
    )
}

fn revoke_target(bench: &mut Workbench, folder: &str, target: &str, cx: &mut Context<Workbench>) {
    let asked = bench
        .target()
        .request_typed::<call::RevokeAllowedTarget>(RevokeTargetParams {
            project: folder.to_owned(),
            target: target.to_owned(),
        });
    let folder = folder.to_owned();
    bench.report(
        asked,
        t!("The allowed target was not revoked"),
        move |bench, _, cx| {
            bench.notify(toast::success(t!("Allowed target revoked")), cx);
            bench.reload_playbook(&folder, cx);
        },
        cx,
    );
}

fn other_row(place: &Place, cx: &mut Context<Workbench>) -> AnyElement {
    let words = match &place.found_in {
        Some(found) => {
            t!(
                "Not production · found in {file} · agents deploy here without asking",
                file = found
            )
        }
        None => t!("Not production · agents deploy here without asking").to_owned(),
    };
    rows::row_parts(
        Some(mark(place, cx)),
        place.name.clone(),
        Some(about(words, cx)),
        div()
            .text_size(crate::theme::ui_text(crate::theme::TEXT_XS))
            .text_color(Tokens::get(cx).text_primary)
            .child(t!("Yours")),
        cx,
    )
    .into_any_element()
}

/// The place's mark: its provider's own where it has one, else a glyph for what it is.
fn mark(place: &Place, cx: &App) -> AnyElement {
    let tint = Tokens::get(cx).text_secondary;
    let bundled = |name: &str| crate::file_icons::named(name, cx);
    let tool = place.name.rsplit_once(" on ").map(|(_, tool)| tool);
    let icon = match place.kind {
        PlaceKind::Vercel => Icon::Vercel,
        PlaceKind::Cloudflare => Icon::Cloudflare,
        PlaceKind::Github => Icon::Github,
        PlaceKind::Aws => Icon::Aws,
        PlaceKind::Rundeck => Icon::Rundeck,
        PlaceKind::Database => Icon::Database,
        PlaceKind::Command => Icon::Terminal,
        PlaceKind::Kubernetes => return picture(bundled("kubernetes"), Icon::Server, tint),
        PlaceKind::Terraform => return picture(bundled("terraform"), Icon::Server, tint),
        PlaceKind::Site => site_mark(&place.name),
        PlaceKind::Connector => connector_mark(&place.name),
        PlaceKind::Other => {
            if matches!(tool, Some("Cloudflare" | "Cloudflare Workers" | "Wrangler")) {
                return ui::picture(Icon::Cloudflare, 14., tint);
            }
            let file = match tool {
                Some("Heroku") => "heroku",
                Some("Firebase") => "firebase",
                Some("Netlify") => "netlify",
                Some("Supabase") => "supabase",
                Some("Serverless") => "serverless",
                _ if place.name.contains("npm") => "npm",
                _ => return ui::picture(Icon::Server, 14., tint),
            };
            return picture(bundled(file), Icon::Server, tint);
        }
    };
    ui::picture(icon, 14., tint)
}

fn picture(
    image: Option<std::sync::Arc<gpui_kit::Image>>,
    instead: Icon,
    tint: gpui_kit::Hsla,
) -> AnyElement {
    match image {
        Some(image) => gpui_kit::img(image)
            .size(px(14.))
            .flex_none()
            .into_any_element(),
        None => ui::picture(instead, 14., tint),
    }
}

/// A site's service mark by its address, or the globe.
fn site_mark(address: &str) -> Icon {
    let href = match address.contains("://") {
        true => address.to_owned(),
        false => format!(
            "https://{}",
            address.split([',', ' ']).next().unwrap_or(address)
        ),
    };
    service_mark(&href).unwrap_or(Icon::Globe)
}

fn connector_mark(name: &str) -> Icon {
    let name = name.to_lowercase();
    [
        ("jira", Icon::Jira),
        ("slack", Icon::Slack),
        ("linear", Icon::Linear),
        ("github", Icon::Github),
        ("gitlab", Icon::Gitlab),
        ("forgejo", Icon::Forgejo),
        ("gitea", Icon::Gitea),
        ("bitbucket", Icon::Bitbucket),
        ("cloudflare", Icon::Cloudflare),
        ("vercel", Icon::Vercel),
        ("rundeck", Icon::Rundeck),
        ("aws", Icon::Aws),
        ("postgres", Icon::Postgresql),
        ("mysql", Icon::Mysql),
    ]
    .into_iter()
    .find(|(word, _)| name.contains(word))
    .map_or(Icon::Plug, |(_, icon)| icon)
}

fn add_button(folder: &str, variant: Variant, this: &Entity<Workbench>) -> Button {
    let (this, folder) = (this.clone(), folder.to_owned());
    Button::new("playbook-place-add", t!("Add a place"), variant).on_click(move |_, window, cx| {
        this.update(cx, |bench, cx| {
            if let Some(settings) = bench.settings_of(&folder) {
                settings.adding = Some(0);
                for input in [settings.place_name.clone(), settings.place_fact.clone()] {
                    input.update(cx, |input, cx| input.set_value("", window, cx));
                }
            }
            bench.parts.redraw_stage(cx);
        })
    })
}

/// The last row before the person confirms: where else to add a place, and Looks right.
fn confirm_foot(
    adding: bool,
    folder: &str,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let (confirm, confirm_folder) = (this.clone(), folder.to_owned());
    let looks_right = Button::new(
        "playbook-places-confirm",
        t!("Looks right"),
        Variant::Primary,
    )
    .on_click(move |_, _, cx| {
        confirm.update(cx, |bench, cx| {
            let asked = bench
                .target()
                .request_typed::<call::ConfirmPlaces>(PlacesParams {
                    project: confirm_folder.clone(),
                });
            let folder = confirm_folder.clone();
            bench.report(
                asked,
                t!("The list was not confirmed"),
                move |bench, _, cx| {
                    bench.notify(toast::success(t!("Production places confirmed")), cx);
                    bench.reload_playbook(&folder, cx);
                },
                cx,
            );
        })
    });
    div()
        .flex()
        .items_center()
        .gap(SPACE_2)
        .px(crate::theme::SPACE_4)
        .py(px(11.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(crate::theme::ui_text(crate::theme::TEXT_2XS_H))
                .text_color(t.text_tertiary)
                .child(t!("Something missing? Tell any agent, or add it here.")),
        )
        .when(!adding, |foot| {
            foot.child(add_button(folder, Variant::Ghost, this))
        })
        .child(looks_right)
        .into_any_element()
}

/// The person names a place and what it is recognised by.
fn add_form(
    settings: &PlaybookTab,
    folder: &str,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let kind = settings.adding.unwrap_or(0);
    let (label, _) = FACTS.get(kind).copied().unwrap_or(FACTS[0]);
    let label = crate::i18n::tr(label);
    let picking = {
        let (this, folder) = (this.clone(), folder.to_owned());
        select(
            "playbook-place-fact",
            label,
            (FACTS.iter().enumerate())
                .map(|(at, (label, example))| {
                    Pick::new(at.to_string(), crate::i18n::tr(label)).hint(*example)
                })
                .collect(),
            Some(kind.to_string().into()),
            false,
            move |key, _, cx| {
                let Ok(at) = key.parse::<usize>() else {
                    return;
                };
                let folder = folder.clone();
                this.update(cx, |bench, cx| {
                    if let Some(settings) = bench.settings_of(&folder) {
                        settings.adding = Some(at);
                    }
                    bench.parts.redraw_stage(cx);
                });
            },
            cx,
        )
    };
    let (save, save_folder) = (this.clone(), folder.to_owned());
    let add = Button::new("playbook-place-save", t!("Add"), Variant::Primary).on_click(
        move |_, _, cx| {
            let folder = save_folder.clone();
            save.update(cx, |bench, cx| add_place(bench, &folder, cx))
        },
    );
    let (cancel, cancel_folder) = (this.clone(), folder.to_owned());
    let close = Button::new("playbook-place-cancel", t!("Cancel"), Variant::Ghost).on_click(
        move |_, _, cx| {
            let folder = cancel_folder.clone();
            cancel.update(cx, |bench, cx| {
                if let Some(settings) = bench.settings_of(&folder) {
                    settings.adding = None;
                }
                bench.parts.redraw_stage(cx);
            })
        },
    );
    div()
        .flex()
        .flex_col()
        .gap(SPACE_2)
        .px(crate::theme::SPACE_4)
        .py(px(11.))
        .border_b(crate::theme::border())
        .border_color(Tokens::get(cx).line_soft)
        .child(Field::new(&settings.place_name))
        .child(
            div()
                .flex()
                .items_center()
                .gap(SPACE_2)
                .child(div().flex_none().child(picking))
                .child(
                    div()
                        .flex_1()
                        .child(Field::new(&settings.place_fact).mono()),
                ),
        )
        .child(
            div()
                .flex()
                .justify_end()
                .gap(SPACE_1H)
                .child(close)
                .child(add),
        )
        .into_any_element()
}

fn add_place(bench: &mut Workbench, folder: &str, cx: &mut Context<Workbench>) {
    let Some(settings) = bench.project_settings.get(folder) else {
        return;
    };
    let name = settings.place_name.read(cx).value().trim().to_owned();
    let value = settings.place_fact.read(cx).value().trim().to_owned();
    let fact = match settings.adding.unwrap_or(0) {
        0 => Recognise::Site { origin: value },
        1 => Recognise::Command { words: value },
        2 => Recognise::KubeContext { name: value },
        3 => Recognise::AwsProfile { name: value },
        4 => Recognise::TerraformWorkspace { name: value },
        5 => Recognise::RundeckJob { path: value },
        _ => Recognise::Package { registry: value },
    };
    let asked = bench
        .target()
        .request_typed::<call::AddPlace>(AddPlaceParams {
            project: folder.to_owned(),
            name,
            production: true,
            recognise: vec![fact],
        });
    let folder = folder.to_owned();
    bench.report(
        asked,
        t!("The place was not added"),
        move |bench, _, cx| {
            if let Some(settings) = bench.settings_of(&folder) {
                settings.adding = None;
            }
            bench.reload_playbook(&folder, cx);
        },
        cx,
    );
}

fn seen_section(
    places: &Places,
    folder: &str,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let (meta, sub) = match places.seen.len() {
        0 => (
            t!("none yet").to_owned(),
            t!("What agents send out that nothing can place shows here after it runs."),
        ),
        count => (
            count.to_string(),
            t!("Agents sent these out and nothing could place them, so they ran. Each is listed once."),
        ),
    };
    let more = (places.more_seen > 0).then(|| {
        rows::note(
            t!(
                "And {count} more, not listed while the list is full. Count some as production to make room.",
                count = places.more_seen
            ),
            cx,
        )
    });
    rows::section(
        t!("Seen, not gated"),
        Some(meta.into()),
        Some(sub.into()),
        false,
        div()
            .children(
                places
                    .seen
                    .iter()
                    .map(|seen| seen_row(seen, folder, this, cx)),
            )
            .children(more),
        cx,
    )
}

fn seen_row(
    seen: &Seen,
    folder: &str,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let label = match &seen.from {
        Some(from) => t!("{what}, from {source}", what = seen.what, source = from),
        None => seen.what.clone(),
    };
    let who = said::at_name(seen.last_name.as_deref());
    let when = ui::time::ago(seen.last_at);
    let words = match seen.times {
        1 => t!("Ran once · {who}, {when}", who = who, when = when),
        times => t!(
            "Ran {times} times · last by {who}, {when}",
            times = times,
            who = who,
            when = when
        ),
    };
    let tint = Tokens::get(cx).text_secondary;
    let icon = match seen.what.contains(' ') {
        true => Icon::Terminal,
        false => site_mark(&seen.what),
    };
    let (this, folder, id) = (this.clone(), folder.to_owned(), seen.id.clone());
    let count = Button::new(
        SharedString::from(format!("playbook-seen-{}", seen.id)),
        t!("Count as production"),
        Variant::Outline,
    )
    .on_click(move |_, _, cx| {
        let (folder, id) = (folder.clone(), id.clone());
        this.update(cx, |bench, cx| {
            let asked = bench
                .target()
                .request_typed::<call::CountAsProduction>(SeenParams {
                    project: folder.clone(),
                    seen: id,
                });
            bench.report(
                asked,
                t!("It was not counted as production"),
                move |bench, _, cx| bench.reload_playbook(&folder, cx),
                cx,
            );
        })
    });
    rows::row_parts(
        Some(ui::picture(icon, 14., tint)),
        label,
        Some(about(words, cx)),
        count,
        cx,
    )
    .into_any_element()
}
