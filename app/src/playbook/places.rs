use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, Context, Entity, FontWeight, InteractiveElement, IntoElement,
    MouseButton, ParentElement, SharedString, Styled,
};
use sikemux_calls::call;
use sikemux_calls::places::{
    AddPlaceParams, PlaceLevelParams, PlacesParams, RevokeTargetParams, SeenParams, TrustAllParams,
};
use sikemux_view::places::{
    AllowedTarget, Level, Place, PlaceKind, PlaceStats, Recognise, Seen,
};
use sikemux_view::playbook::Playbook;

use super::said::{self, Action, Moment};
use super::{section_head, PlaybookTab};
use crate::chat::link::service_mark;
use crate::icons::Icon;
use crate::theme::{
    self, Tokens, SPACE_1H, SPACE_2, SPACE_3, TEXT_2XS_H, TEXT_SM, TEXT_XS, TEXT_XS_H,
};
use crate::toast;
use crate::ui::{self, select, Button, Clicks, Field, Pick, Segmented, Variant};
use crate::workbench::Workbench;

const LEVELS: [(Level, &str, &str); 3] = [
    (
        Level::Yours,
        n!("Yours"),
        n!("Agents ship and report after"),
    ),
    (Level::TellMe, n!("Tell me"), n!("Agents ship and tell you")),
    (Level::Mine, n!("Mine"), n!("Waits for your yes on an ask")),
];

const FACTS: [(&str, &str); 7] = [
    (n!("A website"), "https://hooks.example.com"),
    (n!("A command"), "pnpm deploy:prod"),
    (n!("A Kubernetes context"), "prod-eu"),
    (n!("An AWS profile"), "production"),
    (n!("A Terraform workspace"), "prod"),
    (n!("A Rundeck job"), "prod/deploy-*"),
    (n!("A package registry"), "npm"),
];

pub(super) fn filter_count(playbook: Option<&Playbook>, query: &str) -> usize {
    if query.is_empty() {
        return 0;
    }
    let Some(playbook) = playbook else {
        return 0;
    };
    let place_hits = playbook
        .places
        .places
        .iter()
        .filter(|p| place_matches(p, query))
        .count();
    let target_hits = playbook
        .places
        .allowed_targets
        .iter()
        .filter(|target| target_matches(target, query))
        .count();
    let seen_hits = playbook
        .places
        .seen
        .iter()
        .filter(|s| seen_matches(s, query))
        .count();
    let trust_hit = usize::from("trust all places in this project yolo".contains(query));
    place_hits + target_hits + seen_hits + trust_hit
}

fn target_matches(target: &AllowedTarget, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    target.label.to_lowercase().contains(query)
        || target
            .place
            .as_deref()
            .is_some_and(|p| p.to_lowercase().contains(query))
}

fn place_matches(place: &Place, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    place.name.to_lowercase().contains(query)
        || place
            .found_in
            .as_deref()
            .is_some_and(|f| f.to_lowercase().contains(query))
        || level_word(place.level).to_lowercase().contains(query)
}

fn seen_matches(seen: &Seen, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    seen.what.to_lowercase().contains(query)
        || seen
            .from
            .as_deref()
            .is_some_and(|f| f.to_lowercase().contains(query))
        || seen
            .last_name
            .as_deref()
            .is_some_and(|n| n.to_lowercase().contains(query))
}

pub(super) fn page(
    settings: &PlaybookTab,
    playbook: Option<&Playbook>,
    folder: &str,
    query: &str,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> Vec<AnyElement> {
    let t = Tokens::get(cx).clone();
    let Some(playbook) = playbook else {
        return vec![div()
            .py(px(24.))
            .text_size(theme::ui_text(TEXT_XS_H))
            .text_color(t.text_tertiary)
            .child(t!("Reading…"))
            .into_any_element()];
    };

    let places = &playbook.places;
    let (all_prod, all_other): (Vec<&Place>, Vec<&Place>) =
        places.places.iter().partition(|place| place.production);
    let production: Vec<&Place> = all_prod
        .iter()
        .copied()
        .filter(|p| place_matches(p, query))
        .collect();
    let other: Vec<&Place> = all_other
        .iter()
        .copied()
        .filter(|p| place_matches(p, query))
        .collect();
    let allowed_targets: Vec<&AllowedTarget> = places
        .allowed_targets
        .iter()
        .filter(|target| target_matches(target, query))
        .collect();
    let seen: Vec<&Seen> = places
        .seen
        .iter()
        .filter(|s| seen_matches(s, query))
        .collect();
    let confirmed = places.confirmed;

    let mut out: Vec<AnyElement> = Vec::new();
    if query.is_empty() {
        let intro = match confirmed {
            Some(_) => t!("Agents run everything else. A change to one of these waits for your yes, unless its level says otherwise.").to_owned(),
            None => unconfirmed_words(&all_prod),
        };
        out.push(
            div()
                .max_w(px(620.))
                .text_size(theme::ui_text(TEXT_XS))
                .line_height(theme::ui_text(17.))
                .text_color(t.text_tertiary)
                .whitespace_normal()
                .child(intro)
                .into_any_element(),
        );
    }

    let show_trust_all = query.is_empty() || "trust all places in this project yolo".contains(query);
    let show_prod =
        query.is_empty() || show_trust_all || !production.is_empty() || settings.adding.is_some();
    if show_prod {
        let mut rows_el: Vec<AnyElement> = Vec::new();
        if show_trust_all {
            rows_el.push(trust_all_row(places.trust_all, folder, this, cx));
        }
        for place in &production {
            rows_el.push(place_row(
                place,
                !rows_el.is_empty(),
                confirmed.is_some(),
                settings.open_place.as_deref() == Some(place.id.as_str()),
                folder,
                this,
                cx,
            ));
        }
        if production.is_empty() && settings.adding.is_none() && query.is_empty() {
            rows_el.push(
                div()
                    .when(!rows_el.is_empty(), |row| {
                        row.border_t(theme::border()).border_color(t.line_soft)
                    })
                    .px(px(10.))
                    .py(px(7.))
                    .text_size(theme::ui_text(TEXT_XS))
                    .text_color(t.text_tertiary)
                    .child(t!(
                        "None found. Tell any agent where the project ships, or add it here."
                    ))
                    .into_any_element(),
            );
        }
        if settings.adding.is_some() {
            rows_el.push(add_form(settings, folder, this, cx));
        }
        if confirmed.is_none() && query.is_empty() {
            rows_el.push(confirm_foot(settings.adding.is_some(), folder, this, cx));
        }

        let prod_count =
            (!production.is_empty()).then(|| SharedString::from(production.len().to_string()));
        let prod_note =
            confirmed.map(|at| SharedString::from(t!("confirmed {day}", day = said::day(at))));
        let add_under = (confirmed.is_some() && settings.adding.is_none() && query.is_empty())
            .then(|| {
                div()
                    .mt(SPACE_2)
                    .child(add_button(folder, Variant::Outline, this))
            });

        out.push(
            div()
                .mt(px(16.))
                .flex()
                .flex_col()
                .child(section_head(
                    t!("Production places"),
                    prod_count,
                    prod_note,
                    None,
                    cx,
                ))
                .child(div().mx(px(-10.)).flex().flex_col().children(rows_el))
                .children(add_under)
                .into_any_element(),
        );
    }

    if !allowed_targets.is_empty() {
        out.push(allowed_targets_section(&allowed_targets, folder, this, cx));
    }

    if !other.is_empty() {
        out.push(
            div()
                .mt(px(22.))
                .flex()
                .flex_col()
                .child(section_head(t!("Other places"), None, None, None, cx))
                .child(
                    div().mx(px(-10.)).flex().flex_col().children(
                        other
                            .iter()
                            .enumerate()
                            .map(|(ix, p)| other_row(p, ix > 0, cx)),
                    ),
                )
                .into_any_element(),
        );
    }

    let show_seen = query.is_empty() || !seen.is_empty();
    if show_seen {
        let seen_count = (!seen.is_empty()).then(|| SharedString::from(seen.len().to_string()));
        let body: AnyElement = if seen.is_empty() {
            div()
                .py(px(7.))
                .text_size(theme::ui_text(TEXT_XS))
                .text_color(t.text_tertiary)
                .child(t!(
                    "What agents send out that nothing can place shows here after it runs."
                ))
                .into_any_element()
        } else {
            let more = (places.more_seen > 0).then(|| {
                div()
                    .px(px(10.))
                    .py(px(7.))
                    .text_size(theme::ui_text(TEXT_XS))
                    .text_color(t.text_tertiary)
                    .child(t!(
                        "And {count} more, not listed while the list is full. Count some as production to make room.",
                        count = places.more_seen
                    ))
            });
            div()
                .mx(px(-10.))
                .flex()
                .flex_col()
                .children(
                    seen.iter()
                        .enumerate()
                        .map(|(ix, item)| seen_row(item, ix > 0, folder, this, cx)),
                )
                .children(more)
                .into_any_element()
        };
        out.push(
            div()
                .mt(px(22.))
                .flex()
                .flex_col()
                .child(section_head(
                    t!("Seen, not gated"),
                    seen_count,
                    None,
                    None,
                    cx,
                ))
                .child(body)
                .into_any_element(),
        );
    }

    if !query.is_empty() && out.is_empty() {
        out.push(
            div()
                .py(px(24.))
                .text_size(theme::ui_text(TEXT_XS_H))
                .text_color(t.text_tertiary)
                .child(t!("Nothing in Places matches “{query}”.", query = query))
                .into_any_element(),
        );
    }

    out
}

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
    top_line: bool,
    confirmed: bool,
    open: bool,
    folder: &str,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let shown = if confirmed || place.said_by.is_some() {
        place.level
    } else {
        Level::Mine
    };
    let chosen = LEVELS
        .iter()
        .position(|(level, ..)| *level == shown)
        .unwrap_or(2);
    let hint = LEVELS
        .get(chosen)
        .map_or("", |(_, _, h)| crate::i18n::tr(h));

    let seg = {
        let (this, folder, id) = (this.clone(), folder.to_owned(), place.id.clone());
        div()
            .flex_none()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                Segmented::words(
                    SharedString::from(format!("home-place-lvl-{}", place.id)),
                    LEVELS
                        .iter()
                        .map(|(_, word, _)| (SharedString::from(crate::i18n::tr(word)), None))
                        .collect(),
                    chosen,
                )
                .on_select(move |at, _, cx| {
                    let Some((level, ..)) = LEVELS.get(*at) else {
                        return;
                    };
                    let (folder, id, level) = (folder.clone(), id.clone(), *level);
                    this.update(cx, |bench, cx| set_level(bench, &folder, &id, level, cx));
                }),
            )
    };

    let (this_open, folder_open, place_id) = (this.clone(), folder.to_owned(), place.id.clone());
    let header = div()
        .id(SharedString::from(format!("home-place-{}", place.id)))
        .min_h(px(36.))
        .px(px(10.))
        .py(px(5.))
        .rounded(theme::radius_2())
        .flex()
        .items_center()
        .gap(SPACE_3)
        .cursor_pointer()
        .hover(move |s| s.bg(t.surface_hover))
        .clicks(move |_, _, cx| {
            let (folder, id) = (folder_open.clone(), place_id.clone());
            this_open.update(cx, |bench, cx| {
                if let Some(tab) = bench.settings_of(&folder) {
                    tab.open_place = if tab.open_place.as_deref() == Some(id.as_str()) {
                        None
                    } else {
                        Some(id)
                    };
                }
                bench.parts.redraw_stage(cx);
            });
        })
        .child(
            div()
                .w(px(20.))
                .flex_none()
                .flex()
                .items_center()
                .child(mark(place, cx)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_baseline()
                .gap(SPACE_3)
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(theme::ui_text(TEXT_SM))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.text_primary)
                        .child(place.name.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(theme::ui_text(TEXT_XS))
                        .text_color(t.text_tertiary)
                        .child(hint),
                ),
        )
        .child(seg);

    let fold = open.then(|| {
        let detail: AnyElement = match &place.said_by {
            Some(said_by) => {
                let day = said::day(said_by.at);
                let word = level_word(place.level);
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
                    format!("home-place-said-{}", place.id),
                    words,
                    Moment::of(said_by),
                    undo.into_iter().collect(),
                    this,
                    cx,
                )
            }
            None => div()
                .text_size(theme::ui_text(TEXT_XS))
                .text_color(t.text_secondary)
                .child(found_words(place))
                .into_any_element(),
        };

        div()
            .pl(px(42.))
            .pr(px(10.))
            .pt(px(2.))
            .pb(px(10.))
            .flex()
            .flex_col()
            .gap(SPACE_1H)
            .child(detail)
    });

    div()
        .rounded(theme::radius_2())
        .when(open, |item| item.bg(t.surface_hover.opacity(0.55)))
        .when(top_line && !open, |item| {
            item.child(div().mx(px(10.)).h(theme::border()).bg(t.line_soft))
        })
        .child(header)
        .children(fold)
        .into_any_element()
}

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

fn level_word(level: Level) -> &'static str {
    LEVELS
        .iter()
        .find(|(each, ..)| *each == level)
        .map_or(t!("Mine"), |(_, word, _)| crate::i18n::tr(word))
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

fn other_row(place: &Place, top_line: bool, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    let words = match &place.found_in {
        Some(found) => t!(
            "Not production · found in {file} · agents deploy without asking",
            file = found
        ),
        None => t!("Not production · agents deploy without asking").to_owned(),
    };
    div()
        .when(top_line, |wrap| {
            wrap.child(div().mx(px(10.)).h(theme::border()).bg(t.line_soft))
        })
        .child(
            div()
                .min_h(px(34.))
                .px(px(10.))
                .py(px(5.))
                .flex()
                .items_center()
                .gap(SPACE_3)
                .child(div().w(px(20.)).flex_none().child(mark(place, cx)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_baseline()
                        .gap(SPACE_3)
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(theme::ui_text(TEXT_SM))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.text_primary)
                                .child(place.name.clone()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(theme::ui_text(TEXT_XS))
                                .text_color(t.text_tertiary)
                                .child(words),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(theme::ui_text(TEXT_XS))
                        .text_color(t.text_tertiary)
                        .child(t!("Yours")),
                ),
        )
        .into_any_element()
}

fn seen_row(
    seen: &Seen,
    top_line: bool,
    folder: &str,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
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
    let icon = if seen.what.contains(' ') {
        Icon::Terminal
    } else {
        site_mark(&seen.what)
    };
    let (this, folder, id) = (this.clone(), folder.to_owned(), seen.id.clone());
    let count = Button::new(
        SharedString::from(format!("home-seen-{}", seen.id)),
        t!("Count as production"),
        Variant::Outline,
    )
    .sized(24., 8., TEXT_XS)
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

    div()
        .when(top_line, |wrap| {
            wrap.child(div().mx(px(10.)).h(theme::border()).bg(t.line_soft))
        })
        .child(
            div()
                .min_h(px(36.))
                .px(px(10.))
                .py(px(5.))
                .flex()
                .items_center()
                .gap(SPACE_3)
                .child(
                    div()
                        .w(px(20.))
                        .flex_none()
                        .child(ui::picture(icon, 14., t.text_secondary)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_baseline()
                        .gap(SPACE_3)
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_family(theme::mono_font())
                                .text_size(theme::ui_text(TEXT_XS))
                                .text_color(t.text_primary)
                                .child(label),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(theme::ui_text(TEXT_XS))
                                .text_color(t.text_tertiary)
                                .child(words),
                        ),
                )
                .child(count),
        )
        .into_any_element()
}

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

fn site_mark(address: &str) -> Icon {
    let href = if address.contains("://") {
        address.to_owned()
    } else {
        format!(
            "https://{}",
            address.split([',', ' ']).next().unwrap_or(address)
        )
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
    Button::new("home-place-add", t!("Add a place"), variant)
        .sized(26., 10., TEXT_XS)
        .on_click(move |_, window, cx| {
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

fn confirm_foot(adding: bool, folder: &str, this: &Entity<Workbench>, cx: &App) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let (confirm, confirm_folder) = (this.clone(), folder.to_owned());
    let looks_right = Button::new("home-places-confirm", t!("Looks right"), Variant::Primary)
        .sized(26., 10., TEXT_XS)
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
        .mt(SPACE_2)
        .px(px(10.))
        .py(SPACE_2)
        .border_t(theme::border())
        .border_color(t.line_soft)
        .flex()
        .items_center()
        .gap(SPACE_2)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(theme::ui_text(TEXT_2XS_H))
                .text_color(t.text_tertiary)
                .child(t!("Something missing? Tell any agent, or add it here.")),
        )
        .when(!adding, |foot| {
            foot.child(add_button(folder, Variant::Ghost, this))
        })
        .child(looks_right)
        .into_any_element()
}

fn add_form(
    settings: &PlaybookTab,
    folder: &str,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let kind = settings.adding.unwrap_or(0);
    let (label, _) = FACTS.get(kind).copied().unwrap_or(FACTS[0]);
    let label = crate::i18n::tr(label);
    let picking = {
        let (this, folder) = (this.clone(), folder.to_owned());
        select(
            "home-place-fact",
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
    let add = Button::new("home-place-save", t!("Add"), Variant::Primary)
        .sized(26., 10., TEXT_XS)
        .on_click(move |_, _, cx| {
            let folder = save_folder.clone();
            save.update(cx, |bench, cx| add_place(bench, &folder, cx))
        });
    let (cancel, cancel_folder) = (this.clone(), folder.to_owned());
    let close = Button::new("home-place-cancel", t!("Cancel"), Variant::Ghost)
        .sized(26., 8., TEXT_XS)
        .on_click(move |_, _, cx| {
            let folder = cancel_folder.clone();
            cancel.update(cx, |bench, cx| {
                if let Some(settings) = bench.settings_of(&folder) {
                    settings.adding = None;
                }
                bench.parts.redraw_stage(cx);
            })
        });
    div()
        .px(px(10.))
        .py(SPACE_2)
        .border_t(theme::border())
        .border_color(Tokens::get(cx).line_soft)
        .flex()
        .flex_col()
        .gap(SPACE_2)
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

fn trust_all_row(
    trust_all: bool,
    folder: &str,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let (this, folder) = (this.clone(), folder.to_owned());
    div()
        .min_h(px(40.))
        .px(px(10.))
        .py(px(7.))
        .flex()
        .items_center()
        .gap(SPACE_3)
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
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.text_primary)
                        .child(t!("Trust all places in this project")),
                )
                .child(
                    div()
                        .text_size(theme::ui_text(TEXT_2XS_H))
                        .line_height(theme::ui_text(15.))
                        .text_color(t.text_tertiary)
                        .whitespace_normal()
                        .child(t!(
                            "Agents change any production place here without asking. YOLO mode never asks in this project."
                        )),
                ),
        )
        .child(
            Switch::new("playbook-trust-all")
                .checked(trust_all)
                .on_change(move |on: &bool, _, cx| {
                    let (folder, on) = (folder.clone(), *on);
                    this.update(cx, |bench, cx| set_trust_all(bench, &folder, on, cx));
                }),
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
            let msg = if trust_all {
                t!("All places in this project trusted")
            } else {
                t!("Production places ask again")
            };
            bench.notify(toast::success(msg), cx);
            bench.reload_playbook(&folder, cx);
        },
        cx,
    );
}

fn allowed_targets_section(
    targets: &[&AllowedTarget],
    folder: &str,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let rows = targets.iter().enumerate().map(|(ix, target)| {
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
        div()
            .when(ix > 0, |row| {
                row.border_t(theme::border()).border_color(t.line_soft)
            })
            .min_h(px(36.))
            .px(px(10.))
            .py(px(6.))
            .flex()
            .items_center()
            .gap(SPACE_3)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .child(
                        div()
                            .truncate()
                            .text_size(theme::ui_text(TEXT_SM))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.text_primary)
                            .child(target.label.clone()),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(theme::ui_text(TEXT_2XS_H))
                            .text_color(t.text_tertiary)
                            .child(detail),
                    ),
            )
            .child(
                Button::new(
                    SharedString::from(format!("playbook-revoke-target-{}", target.key)),
                    t!("Revoke"),
                    Variant::Ghost,
                )
                .sized(24., 8., TEXT_XS)
                .on_click(move |_, _, cx| {
                    let (folder, key) = (folder.clone(), key.clone());
                    this.update(cx, |bench, cx| revoke_target(bench, &folder, &key, cx));
                }),
            )
            .into_any_element()
    });
    div()
        .mt(px(22.))
        .flex()
        .flex_col()
        .child(section_head(
            t!("Always allowed"),
            Some(SharedString::from(targets.len().to_string())),
            Some(
                t!("Specific targets allowed from a gate card. Other targets and releases still ask.")
                    .into(),
            ),
            None,
            cx,
        ))
        .child(div().mx(px(-10.)).flex().flex_col().children(rows))
        .into_any_element()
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
