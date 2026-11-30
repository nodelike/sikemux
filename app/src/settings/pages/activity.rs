//! What agents did across every project: the totals, the calendar, and the
//! share each model, agent and project had, priced at API rates.

use std::sync::Arc;

use chrono::TimeZone;
use gpui_kit::base::Popover;
use gpui_kit::component::input::InputState;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, relative, Anchor, AnyElement, App, AppContext, ClipboardItem, Context, Entity,
    FontWeight, Image, ImageFormat, InteractiveElement, IntoElement, ParentElement, SharedString,
    Styled, WeakEntity, Window,
};
use serde_json::{json, Map, Value};
use sikemux_calls::activity_log::ActivityModel;
use sikemux_calls::activity_log::ActivityPriceParams;
use sikemux_calls::activity_log::ActivityShare;
use sikemux_calls::activity_log::ActivitySummary;
use sikemux_calls::activity_log::ActivitySummaryParams;
use sikemux_calls::activity_log::ActivityTotals;
use sikemux_calls::activity_log::PriceOverride;
use sikemux_calls::call;

use super::week_card;
use crate::activity_view::{self, Metric};
use crate::core::{utc_offset_minutes, Target};
use crate::icons::Icon;
use crate::reads::Read;
use crate::settings::index::Page::Usage;
use crate::settings::index::{row, section, Entry};
use crate::settings::rows;
use crate::settings::Settings;
use crate::theme::{
    self, Tokens, SPACE_0, SPACE_1, SPACE_1H, SPACE_2, SPACE_2H, SPACE_3, SPACE_4, TEXT_2XS,
    TEXT_2XS_H, TEXT_SM, TEXT_XL,
};
use crate::toast;
use crate::ui;
use crate::ui::numbers::{compact, money, whole};
use crate::ui::time::total;
use crate::ui::Clicks;
use crate::workbench::Workbench;

/// What a search finds on this page.
pub(in crate::settings) const ENTRIES: &[Entry] = &[
    section(Usage, "Breakdown", "activity stats statistics analytics dashboard profile usage breakdown share"),
    row(
        Usage,
        "Breakdown",
        "Totals for 7 days, 30 days or all",
        "overview usage totals sessions chats tokens commits hours agent time cost spend dollars money at api prices range since 7 days 30 days all",
    ),
    row(
        Usage,
        "Breakdown",
        "By model · By agent · By project",
        "by model by agent by project breakdown cost split cache opus sonnet gpt claude codex repositories",
    ),
    row(Usage, "Breakdown", "Set price", "price pricing per million your price published"),
    row(Usage, "Breakdown", "Share your week", "share week picture png copy image card"),
    section(Usage, "Activity", "calendar heatmap contributions streak days year"),
];

/// How wide the float shows the card.
const PREVIEW_WIDTH: f32 = 316.;

/// The price being entered for a model, in USD per million tokens, and the week's card.
pub struct Fields {
    model: Option<String>,
    prices: Vec<Entity<InputState>>,
    week: Week,
    by: By,
    range: Range,
}

/// How far back the breakdown counts.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Range {
    Week,
    Month,
    #[default]
    All,
}

impl Range {
    const ALL: [Range; 3] = [Range::Week, Range::Month, Range::All];

    fn label(self) -> &'static str {
        match self {
            Range::Week => t!("7 days"),
            Range::Month => t!("30 days"),
            Range::All => t!("All"),
        }
    }

    fn days(self) -> Option<i64> {
        match self {
            Range::Week => Some(7),
            Range::Month => Some(30),
            Range::All => None,
        }
    }
}

/// Which list the breakdown shows.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum By {
    #[default]
    Model,
    Agent,
    Project,
}

impl By {
    const ALL: [By; 3] = [By::Model, By::Agent, By::Project];

    fn label(self) -> &'static str {
        match self {
            By::Model => t!("By model"),
            By::Agent => t!("By agent"),
            By::Project => t!("By project"),
        }
    }
}

/// The card of the last seven days, from the moment its float opens.
#[derive(Clone)]
enum Week {
    Reading,
    Empty,
    Failed,
    Drawn {
        saved: Arc<Image>,
        preview: Arc<Image>,
    },
}

/// Each price the form asks for, and whether it may be left empty.
const PRICES: [(&str, &str, bool); 4] = [
    ("input", n!("Input"), false),
    ("output", n!("Output"), false),
    ("cacheRead", n!("Cache read"), true),
    ("cacheWrite", n!("Cache write"), true),
];

pub(super) fn make(bench: &mut Workbench, _: &mut Window, cx: &mut Context<Workbench>) {
    let range = Range::default();
    watch(bench, range);
    let fields = Fields {
        model: None,
        prices: Vec::new(),
        week: Week::Reading,
        by: By::Model,
        range,
    };
    super::change_pages(bench, cx, |pages, _| pages.activity = Some(fields));
}

/// Keeps the core answering what agents did over `range`.
fn watch(bench: &Workbench, range: Range) {
    Target::here(&bench.asks).watch::<call::ActivitySummary>(
        Read::ActivityEverywhere,
        ActivitySummaryParams {
            utc_offset_minutes: i64::from(utc_offset_minutes()),
            project: None,
            since_ms: range.days().map(|days| week_card::span(days).0),
        },
    );
}

/// Changes the price form, and draws the pages again.
fn change_fields<R>(
    bench: &Workbench,
    cx: &mut App,
    change: impl FnOnce(&mut Fields, &mut Context<Settings>) -> R,
) -> Option<R> {
    super::change_form(bench, cx, |pages| pages.activity.as_mut(), change)
}

/// Opens the price form for `model`, filled with the price the person gave it.
fn edit(
    bench: &mut Workbench,
    model: String,
    price: Option<PriceOverride>,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    let prices = PRICES
        .iter()
        .enumerate()
        .map(|(at, (_, _, optional))| {
            let value = price
                .and_then(|price| {
                    [
                        Some(price.input),
                        Some(price.output),
                        price.cache_read,
                        price.cache_write,
                    ]
                    .get(at)
                    .copied()
                    .flatten()
                })
                .map(|value| value.to_string())
                .unwrap_or_default();
            cx.new(|cx| {
                let mut input = InputState::new(window, cx).placeholder(if *optional {
                    t!("same as input")
                } else {
                    "0.00"
                });
                input.set_value(value, window, cx);
                input
            })
        })
        .collect();
    change_fields(bench, cx, |fields, _| {
        fields.model = Some(model);
        fields.prices = prices;
    });
}

fn close_form(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    change_fields(bench, cx, |fields, _| {
        fields.model = None;
        fields.prices.clear();
    });
}

fn set_price(bench: &Workbench, model: &str, price: Option<PriceOverride>) {
    Target::here(&bench.asks).call_typed::<call::SetActivityPrice>(ActivityPriceParams {
        model: model.to_owned(),
        price,
    });
}

/// The prices typed, or none while one is missing or not a price.
fn typed_price(prices: &[Entity<InputState>], cx: &App) -> Option<PriceOverride> {
    let mut price = Map::new();
    for ((key, _, optional), input) in PRICES.iter().zip(prices) {
        let text = input.read(cx).value().trim().to_owned();
        if text.is_empty() {
            match optional {
                true => continue,
                false => return None,
            }
        }
        let value: f64 = text
            .parse()
            .ok()
            .filter(|value: &f64| value.is_finite() && *value >= 0.)?;
        price.insert((*key).to_owned(), json!(value));
    }
    serde_json::from_value(Value::Object(price)).ok()
}

fn percent(part: f64, whole: f64) -> i64 {
    match whole > 0. {
        true => (part / whole * 100.).round() as i64,
        false => 0,
    }
}

/// A share's value under the calendar's measure.
fn share_value(share: &ActivityShare, measure: Metric) -> String {
    let value = measure.of_share(share);
    if value <= 0. {
        return "—".into();
    }
    match measure {
        Metric::Cost => money(value),
        Metric::Tokens => compact(value),
        Metric::AgentTime => total(value),
        Metric::Commits | Metric::Sessions => whole(value),
    }
}

/// A line in a list of shares: its mark, its name with a quieter line under
/// it, what else it did, and its value.
fn share_row(
    mark: AnyElement,
    title: String,
    under: Option<String>,
    details: String,
    value: AnyElement,
    t: &Tokens,
) -> gpui_kit::Div {
    div()
        .flex()
        .items_center()
        .gap(SPACE_3)
        .px(SPACE_4)
        .py(px(9.))
        .border_b(crate::theme::border())
        .border_color(t.line_soft)
        .child(ui::mark_box(20., mark))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .truncate()
                        .text_size(crate::theme::ui_text(TEXT_SM))
                        .text_color(t.text_primary)
                        .child(title),
                )
                .children(under.map(|under| {
                    div()
                        .truncate()
                        .font_family(theme::mono_font())
                        .text_size(crate::theme::ui_text(TEXT_2XS))
                        .text_color(t.text_tertiary)
                        .child(under)
                })),
        )
        .child(
            div()
                .flex_none()
                .text_size(crate::theme::ui_text(TEXT_2XS_H))
                .text_color(t.text_tertiary)
                .child(details),
        )
        .child(
            div()
                .flex_none()
                .min_w(px(64.))
                .flex()
                .justify_end()
                .font_features(theme::tabular())
                .text_size(crate::theme::ui_text(TEXT_SM))
                .text_color(t.text_primary)
                .child(value),
        )
}

fn shares(
    bench: &Workbench,
    shares: &[ActivityShare],
    agents: bool,
    measure: Metric,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    if shares.is_empty() {
        return rows::note(t!("Nothing recorded yet."), cx);
    }
    div()
        .children(shares.iter().map(|share| {
            let name = share.name.as_str();
            let details: Vec<String> = [
                Metric::Sessions,
                Metric::Tokens,
                Metric::Commits,
                Metric::AgentTime,
            ]
            .into_iter()
            .map(|other| (other, other.of_share(share)))
            .filter(|(other, value)| *other != measure && *value > 0.)
            .map(|(other, value)| match other {
                Metric::Sessions if value == 1. => t!("1 session").to_owned(),
                Metric::Sessions => t!("{count} sessions", count = whole(value)),
                Metric::Tokens => t!("{count} tokens", count = compact(value)),
                Metric::Commits if value == 1. => t!("1 commit").to_owned(),
                Metric::Commits => t!("{count} commits", count = whole(value)),
                _ => total(value),
            })
            .collect();
            let (mark, title, under) = match agents {
                true => (
                    ui::mark(name, 20., cx),
                    bench.agent_name(name).to_owned(),
                    None,
                ),
                false => (
                    ui::icon(Icon::Folder, 16.)
                        .text_color(t.text_tertiary)
                        .into_any_element(),
                    std::path::Path::new(name)
                        .file_name()
                        .map(|base| base.to_string_lossy().into_owned())
                        .unwrap_or_else(|| name.to_owned()),
                    Some(crate::ui::path::tilde(
                        name,
                        crate::ui::path::this_home().as_deref(),
                    )),
                ),
            };
            share_row(
                mark,
                title,
                under,
                details.join(" · "),
                div().child(share_value(share, measure)).into_any_element(),
                &t,
            )
        }))
        .into_any_element()
}

fn price_form(
    model: &str,
    fields: &Fields,
    own: bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let valid = typed_price(&fields.prices, cx).is_some();
    let (save, revert, cancel) = (this.clone(), this.clone(), this.clone());
    let (model_save, model_revert) = (model.to_owned(), model.to_owned());
    div()
        .flex()
        .flex_col()
        .gap(SPACE_2H)
        .px(SPACE_4)
        .py(SPACE_3)
        .border_b(crate::theme::border())
        .border_color(t.line_soft)
        .bg(t.surface_sunken)
        .child(
            div()
                .text_size(crate::theme::ui_text(TEXT_2XS_H))
                .text_color(t.text_tertiary)
                .child(t!(
                    "USD per million tokens. Cache prices default to the input price."
                )),
        )
        .child(
            div()
                .flex()
                .gap(SPACE_2)
                .children(
                    PRICES
                        .iter()
                        .zip(&fields.prices)
                        .map(|((_, label, _), input)| {
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(SPACE_1)
                                .child(
                                    div()
                                        .text_size(crate::theme::ui_text(TEXT_2XS))
                                        .text_color(t.text_tertiary)
                                        .child(crate::i18n::tr(label)),
                                )
                                .child(ui::Field::new(input))
                        }),
                ),
        )
        .child(
            div()
                .flex()
                .justify_end()
                .gap(SPACE_2)
                .when(own, |actions| {
                    actions.child(
                        ui::Button::new(
                            "price-published",
                            t!("Use published price"),
                            ui::Variant::Outline,
                        )
                        .on_click(move |_, _, cx| {
                            revert.update(cx, |bench, cx| {
                                set_price(bench, &model_revert, None);
                                close_form(bench, cx);
                            })
                        }),
                    )
                })
                .child(
                    ui::Button::new("price-cancel", t!("Cancel"), ui::Variant::Outline)
                        .on_click(move |_, _, cx| cancel.update(cx, close_form)),
                )
                .child(
                    ui::Button::new("price-save", t!("Save"), ui::Variant::Primary)
                        .disabled(!valid)
                        .on_click(move |_, _, cx| {
                            save.update(cx, |bench, cx| {
                                let price = super::state(bench, cx)
                                    .and_then(|pages| pages.activity.as_ref())
                                    .and_then(|fields| typed_price(&fields.prices, cx));
                                if let Some(price) = price {
                                    set_price(bench, &model_save, Some(price));
                                    close_form(bench, cx);
                                }
                            })
                        }),
                ),
        )
        .into_any_element()
}

fn models(
    summary: &ActivitySummary,
    fields: &Fields,
    measure: Metric,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let models = &summary.models;
    if models.is_empty() {
        return rows::note(t!("Nothing recorded yet."), cx);
    }
    let prices = &summary.pricing.overrides;
    div()
        .when(measure == Metric::Cost, |list| list.child(cost_legend(&t)))
        .children(models.iter().map(|model| {
            let id = model.model.clone();
            let name = crate::ui::model_name(&id);
            let own = prices.get(&id).copied();
            let cost = model.cost_usd;
            let details: Vec<String> = [
                Some(t!(
                    "{count} tokens",
                    count = compact((model.input + model.output + model.cache_write) as f64)
                )),
                (model.cache_write > 0)
                    .then(|| t!("{count} written", count = compact(model.cache_write as f64))),
                (model.fast_cost_usd > 0.).then(|| {
                    t!(
                        "{percent}% fast",
                        percent = percent(model.fast_cost_usd, cost)
                    )
                }),
            ]
            .into_iter()
            .flatten()
            .collect();
            let value = match model.priced {
                true => div().child(money(cost)),
                false => div().text_color(t.text_tertiary).child(t!("No price")),
            };
            let row = share_row(
                ui::mark(&model.agent, 20., cx),
                name.clone(),
                (name != id).then(|| id.clone()),
                details.join(" · "),
                value.into_any_element(),
                &t,
            )
            .when(own.is_some(), |row| {
                row.child(
                    div()
                        .flex_none()
                        .text_size(crate::theme::ui_text(TEXT_2XS_H))
                        .text_color(t.text_tertiary)
                        .child(t!("your price")),
                )
            })
            .child(price_menu(&id, own, this));
            let split = (measure == Metric::Cost && model.priced && cost > 0.)
                .then(|| cost_split(model, &t));
            div()
                .border_b(crate::theme::border())
                .border_color(t.line_soft)
                .child(row.border_b_0())
                .children(split)
                .when(fields.model.as_deref() == Some(id.as_str()), |model| {
                    model.child(price_form(&id, fields, own.is_some(), this, cx))
                })
        }))
        .into_any_element()
}

/// A model's ⋯ menu: give it a price of your own, or go back to the published one.
fn price_menu(model: &str, own: Option<PriceOverride>, this: &Entity<Workbench>) -> AnyElement {
    let (this, model) = (this.clone(), model.to_owned());
    let trigger = ui::IconButton::new(
        SharedString::from(format!("price-more-{model}")),
        Icon::More,
        t!("More"),
    )
    .compact();
    ui::menu_button(
        SharedString::from(format!("price-menu-{model}")),
        Anchor::BottomRight,
        trigger,
        move |mut popup, _, cx| {
            let (set_this, set_model) = (this.clone(), model.clone());
            popup = popup.item(
                ui::MenuRow::new(t!("Set price…"))
                    .icon(Icon::Tag)
                    .item(cx)
                    .on_click(move |_, window, cx| {
                        let model = set_model.clone();
                        set_this.update(cx, |bench, cx| edit(bench, model, own, window, cx))
                    }),
            );
            if own.is_some() {
                let (back_this, back_model) = (this.clone(), model.clone());
                popup = popup.item(
                    ui::MenuRow::new(t!("Use the published price"))
                        .icon(Icon::Refresh)
                        .item(cx)
                        .on_click(move |_, _, cx| {
                            back_this.update(cx, |bench, cx| {
                                set_price(bench, &back_model, None);
                                close_form(bench, cx);
                            })
                        }),
                );
            }
            popup
        },
    )
    .into_any_element()
}

/// The kinds of token a model's cost is split into, in the order its bar draws them.
fn cost_parts(t: &Tokens) -> [(&'static str, gpui_kit::Hsla); 4] {
    [
        (t!("Input"), t.text_tertiary),
        (t!("Output"), t.text_primary),
        (t!("Cache read"), t.accent),
        (t!("Cache write"), t.warn),
    ]
}

fn swatch(colour: gpui_kit::Hsla) -> gpui_kit::Div {
    div().flex_none().size(px(7.)).rounded(px(2.)).bg(colour)
}

/// The names of the cost split's colours, said once over the list of models.
fn cost_legend(t: &Tokens) -> AnyElement {
    div()
        .pl(SPACE_4 + px(20.) + SPACE_3)
        .pr(SPACE_4)
        .py(px(9.))
        .border_b(crate::theme::border())
        .border_color(t.line_soft)
        .flex()
        .flex_wrap()
        .gap_x(px(14.))
        .gap_y(SPACE_1)
        .text_size(crate::theme::ui_text(TEXT_2XS))
        .text_color(t.text_tertiary)
        .children(cost_parts(t).map(|(name, colour)| {
            div()
                .flex()
                .items_center()
                .gap(SPACE_1H)
                .child(swatch(colour))
                .child(name)
        }))
        .into_any_element()
}

/// What a model's cost went on, by kind of token.
fn cost_split(model: &ActivityModel, t: &Tokens) -> AnyElement {
    let costs = &model.costs;
    let amounts = [
        costs.input,
        costs.output,
        costs.cache_read,
        costs.cache_write,
    ];
    let parts: Vec<_> = cost_parts(t)
        .into_iter()
        .zip(amounts)
        .filter(|(_, amount)| *amount > 0.)
        .map(|((_, colour), amount)| (colour, amount))
        .collect();
    let total = costs.total().max(f64::EPSILON);
    div()
        .pl(SPACE_4 + px(20.) + SPACE_3)
        .pr(SPACE_4)
        .pb(SPACE_3)
        .flex()
        .flex_col()
        .gap(SPACE_1H)
        .child(
            div()
                .flex()
                .gap(px(1.))
                .h(px(6.))
                .rounded(px(3.))
                .overflow_hidden()
                .children(parts.iter().map(|(colour, amount)| {
                    div()
                        .h_full()
                        .flex_basis(relative((amount / total) as f32))
                        .bg(*colour)
                })),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap_x(SPACE_3)
                .gap_y(SPACE_1)
                .font_features(theme::tabular())
                .text_size(crate::theme::ui_text(TEXT_2XS_H))
                .text_color(t.text_secondary)
                .children(parts.iter().map(|(colour, amount)| {
                    div()
                        .flex()
                        .items_center()
                        .gap(SPACE_1H)
                        .child(swatch(*colour))
                        .child(money(*amount))
                })),
        )
        .into_any_element()
}

/// The totals across the top, each a button that picks the measure the page shows.
fn stats(
    totals: &ActivityTotals,
    measure: Metric,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let cost = totals.cost_usd;
    let stats = [
        (
            Metric::AgentTime,
            t!("Agent time"),
            total(totals.agent_ms as f64),
        ),
        (Metric::Sessions, t!("Chats"), whole(totals.sessions as f64)),
        (
            Metric::Tokens,
            t!("Tokens"),
            compact(activity_view::burnt(totals)),
        ),
        (Metric::Commits, t!("Commits"), whole(totals.commits as f64)),
        (
            Metric::Cost,
            t!("At API prices"),
            if cost > 0. { money(cost) } else { "—".into() },
        ),
    ];
    let last = stats.len() - 1;
    div()
        .flex()
        .border_y(crate::theme::border())
        .border_color(t.border)
        .children(
            stats
                .into_iter()
                .enumerate()
                .map(|(index, (shown, label, value))| {
                    let on = shown == measure;
                    let this = this.clone();
                    div()
                        .id(("usage-stat", index))
                        .relative()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(3.))
                        .px(SPACE_4)
                        .pt(SPACE_3)
                        .pb(px(13.))
                        .when(index < last, |stat| {
                            stat.border_r(crate::theme::border())
                                .border_color(t.line_soft)
                        })
                        .when(on, |stat| {
                            stat.bg(t.surface_chosen).child(
                                div()
                                    .absolute()
                                    .left_0()
                                    .right_0()
                                    .bottom(px(-1.))
                                    .h(px(2.))
                                    .bg(t.accent),
                            )
                        })
                        .when(!on, |stat| stat.hover(|stat| stat.bg(t.surface_hover)))
                        .child(
                            ui::text(value, TEXT_XL, FontWeight::SEMIBOLD)
                                .truncate()
                                .line_height(crate::theme::ui_text(22.))
                                .font_features(theme::tabular())
                                .text_color(t.text_primary),
                        )
                        .child(
                            ui::text(label, TEXT_2XS_H, FontWeight::NORMAL)
                                .truncate()
                                .text_color(match on {
                                    true => t.text_secondary,
                                    false => t.text_tertiary,
                                }),
                        )
                        .clicks(move |_, _, cx| {
                            this.update(cx, |bench, cx| {
                                bench.calendar.metric = shown;
                                bench.parts.redraw_stage(cx);
                            })
                        })
                }),
        )
        .into_any_element()
}

fn pricing_note(summary: &ActivitySummary, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    let unpriced = summary.totals.unpriced_tokens as f64;
    let fetched = (summary.pricing.fetched_at_ms)
        .and_then(|ms| chrono::Local.timestamp_millis_opt(ms).single());
    let source = match fetched {
        Some(at) => t!("Prices from {date}", date = at.format("%b %-d")),
        None => t!("Published prices could not be loaded").to_owned(),
    };
    let line = match unpriced > 0. {
        true => {
            let unpriced = t!("{count} tokens have no price", count = compact(unpriced));
            format!("{unpriced} · {source}")
        }
        false => source,
    };
    div()
        .flex()
        .flex_col()
        .gap(SPACE_0)
        .px(SPACE_4)
        .py(SPACE_2H)
        .text_size(crate::theme::ui_text(TEXT_2XS_H))
        .text_color(t.text_tertiary)
        .child(t!(
            "Cost is at API prices from models.dev; plans bill separately. Only work inside Sikemux counts."
        ))
        .child(line)
        .into_any_element()
}

/// Asks the core for the last seven days, which the card is drawn from once they arrive.
fn read_week(bench: &Workbench, cx: &mut App) {
    let (since, _) = week_card::window();
    Target::here(&bench.asks).answer::<call::ActivitySummary>(
        Read::ActivityWeek,
        ActivitySummaryParams {
            utc_offset_minutes: i64::from(utc_offset_minutes()),
            project: None,
            since_ms: Some(since),
        },
    );
    change_fields(bench, cx, |fields, cx| {
        fields.week = Week::Reading;
        cx.notify();
    });
}

/// Draws the card from the week the core answered, away from the main thread.
pub fn week_read(
    bench: &mut Workbench,
    summary: Option<ActivitySummary>,
    cx: &mut Context<Workbench>,
) {
    let (_, range) = week_card::window();
    let card = match summary {
        None => Err(Week::Failed),
        Some(summary) => {
            week_card::Card::of(&summary, &range, &bench.reads.catalog).ok_or(Week::Empty)
        }
    };
    let card = match card {
        Ok(card) => card,
        Err(week) => {
            change_fields(bench, cx, |fields, cx| {
                fields.week = week;
                cx.notify();
            });
            return;
        }
    };
    let drawn = cx.background_spawn(async move {
        let saved = week_card::draw(&card, week_card::SAVED_SCALE)?;
        let preview = week_card::draw(&card, week_card::PREVIEW_SCALE)?;
        Ok::<_, String>((saved, preview))
    });
    cx.spawn(async move |bench, cx| {
        let week = match drawn.await {
            Ok((saved, preview)) => Week::Drawn {
                saved: Arc::new(Image::from_bytes(ImageFormat::Png, saved)),
                preview: Arc::new(Image::from_bytes(ImageFormat::Png, preview)),
            },
            Err(error) => {
                eprintln!("sikemux: the week's card could not be drawn: {error}");
                Week::Failed
            }
        };
        let _ = bench.update(cx, |bench, cx| {
            change_fields(bench, cx, |fields, cx| {
                fields.week = week;
                cx.notify();
            })
        });
    })
    .detach();
}

/// "Share your week" on the breakdown's heading, opening the card with ways to keep it.
fn share_week(fields: &Fields, this: &Entity<Workbench>) -> AnyElement {
    let week = fields.week.clone();
    let opened = this.downgrade();
    let content_bench = this.downgrade();
    Popover::new("usage-share-week")
        .anchor(Anchor::TopRight)
        .offset(SPACE_1H)
        .trigger_with(|_, _, _| {
            ui::Button::new(
                "usage-share-week",
                t!("Share your week"),
                ui::Variant::Outline,
            )
            .icon(Icon::Share)
            .into_any_element()
        })
        .on_open_change(move |open, _, cx| {
            if *open {
                let _ = opened.update(cx, |bench, cx| read_week(bench, cx));
            }
        })
        .content(move |_, _, cx| week_float(&week, content_bench, cx))
        .into_any_element()
}

fn week_float(week: &Week, bench: WeakEntity<Workbench>, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    let frame = div()
        .w(px(PREVIEW_WIDTH))
        .h(px(PREVIEW_WIDTH * 9. / 16.))
        .rounded(px(6.))
        .border(theme::border())
        .border_color(t.border)
        .bg(gpui_kit::black())
        .overflow_hidden();
    let words = |text: &str| {
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .text_size(crate::theme::ui_text(TEXT_SM))
            .text_color(t.text_tertiary)
            .child(SharedString::from(text.to_owned()))
    };
    let (preview, kept) = match week {
        Week::Drawn { saved, preview } => (
            frame.child(gpui_kit::img(preview.clone()).size_full()),
            Some(saved.clone()),
        ),
        Week::Reading => (frame.child(words(t!("Reading the week…"))), None),
        Week::Empty => (frame.child(words(t!("Nothing recorded this week."))), None),
        Week::Failed => (frame.child(words(t!("The week could not be read."))), None),
    };
    let (_, range) = week_card::window();
    let save_bench = bench.clone();
    let save_card = kept.clone();
    let copy_card = kept.clone();
    ui::float(cx)
        .p(SPACE_3)
        .flex()
        .flex_col()
        .gap(SPACE_3)
        .child(preview)
        .child(
            div()
                .flex()
                .items_center()
                .gap(SPACE_2)
                .child(
                    div()
                        .flex_1()
                        .text_size(crate::theme::ui_text(TEXT_SM))
                        .text_color(t.text_secondary)
                        .child(range),
                )
                .child(
                    ui::Button::new("usage-week-save", t!("Save PNG"), ui::Variant::Outline)
                        .icon(Icon::Download)
                        .disabled(kept.is_none())
                        .on_click(move |_, _, cx| {
                            if let Some(card) = &save_card {
                                save_week(save_bench.clone(), card.clone(), cx);
                            }
                        }),
                )
                .child(
                    ui::Button::new("usage-week-copy", t!("Copy image"), ui::Variant::Primary)
                        .icon(Icon::Copy)
                        .disabled(kept.is_none())
                        .on_click(move |_, _, cx| {
                            if let Some(card) = &copy_card {
                                cx.write_to_clipboard(ClipboardItem::new_image(card));
                                toast::show(
                                    &bench,
                                    toast::success(t!("Copied the week's picture")),
                                    cx,
                                );
                            }
                        }),
                ),
        )
        .into_any_element()
}

/// Asks where to keep the card, then writes it there.
fn save_week(bench: WeakEntity<Workbench>, card: Arc<Image>, cx: &mut App) {
    let (_, range) = week_card::window();
    let name = format!(
        "sikemux-week-{}.png",
        range.replace(' ', "-").to_lowercase()
    );
    let folder = sikemux_process::paths::home()
        .map(|home| home.join("Downloads"))
        .unwrap_or_default();
    let picked = cx.prompt_for_new_path(&folder, Some(&name));
    cx.spawn(async move |cx| {
        let Ok(Ok(Some(path))) = picked.await else {
            return;
        };
        let note = match std::fs::write(&path, card.bytes()) {
            Ok(()) => toast::success(t!(
                "Saved the week's picture as {name}",
                name = path.file_name().unwrap_or_default().to_string_lossy()
            )),
            Err(error) => {
                toast::error(t!("The picture could not be saved: {error}", error = error))
            }
        };
        cx.update(|cx| toast::show(&bench, note, cx));
    })
    .detach();
}

pub fn render(
    bench: &Workbench,
    pages: &super::State,
    lit: &dyn Fn(&str) -> bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> Vec<AnyElement> {
    let Some(fields) = &pages.activity else {
        return Vec::new();
    };
    let read = bench.reads.activity_everywhere.as_ref();
    let failed = read.is_some_and(Option::is_none);
    let summary = read.and_then(Option::as_ref);
    let measure = bench.calendar.metric;
    let totals = summary.map(|summary| &summary.totals);
    let overview = match totals {
        _ if failed => rows::note(t!("Activity could not be read."), cx),
        Some(totals) if activity_view::is_empty(totals) && fields.range == Range::All => rows::note(
            t!("Nothing counted yet. Agent time, tokens and commits show up after your first chat."),
            cx,
        ),
        Some(totals) => stats(totals, measure, this, cx),
        None => rows::note(t!("Reading activity…"), cx),
    };
    let span = match fields.range.days() {
        Some(days) => Some(week_card::span(days).1),
        None => totals
            .and_then(|totals| totals.first_at_ms)
            .and_then(|ms| chrono::Local.timestamp_millis_opt(ms).single())
            .map(|at| t!("Since {date}", date = at.format("%b %-d, %Y"))),
    };
    let range = {
        let this = this.clone();
        ui::Segmented::words(
            "usage-range",
            Range::ALL
                .iter()
                .map(|range| (SharedString::from(range.label()), None))
                .collect(),
            Range::ALL
                .iter()
                .position(|range| *range == fields.range)
                .unwrap_or(0),
        )
        .on_select(move |ix, _, cx| {
            let range = Range::ALL.get(*ix).copied().unwrap_or_default();
            this.update(cx, |bench, cx| {
                watch(bench, range);
                change_fields(bench, cx, |fields, _| fields.range = range);
            });
        })
    };
    let range = div()
        .flex()
        .items_center()
        .gap(SPACE_2H)
        .px(SPACE_4)
        .py(SPACE_3)
        .child(range)
        .children(span.map(|span| {
            div()
                .text_size(crate::theme::ui_text(TEXT_2XS_H))
                .text_color(Tokens::get(cx).text_tertiary)
                .child(span)
        }));
    let calendar = match summary {
        Some(summary) => div()
            .p(SPACE_4)
            .child(activity_view::calendar(summary, bench, this, cx))
            .into_any_element(),
        None => div().into_any_element(),
    };
    let pick = {
        let this = this.clone();
        ui::Segmented::words(
            "usage-by",
            By::ALL
                .iter()
                .map(|by| (SharedString::from(by.label()), None))
                .collect(),
            By::ALL.iter().position(|by| *by == fields.by).unwrap_or(0),
        )
        .on_select(move |ix, _, cx| {
            let by = By::ALL.get(*ix).copied().unwrap_or_default();
            this.update(cx, |bench, cx| {
                change_fields(bench, cx, |fields, _| fields.by = by);
            });
        })
    };
    let list = summary.map(|summary| match fields.by {
        By::Model => models(summary, fields, measure, this, cx),
        By::Agent => shares(bench, &summary.agents, true, measure, cx),
        By::Project => {
            let shown = summary.projects.get(..8).unwrap_or(&summary.projects);
            shares(bench, shown, false, measure, cx)
        }
    });
    let breakdown = div()
        .flex()
        .flex_col()
        .child(range)
        .child(overview)
        .when(summary.is_some(), |body| {
            body.child(div().px(SPACE_4).pt(SPACE_3).pb(SPACE_2).child(pick))
        })
        .children(list);
    vec![
        rows::section_with(
            n!("Breakdown"),
            None,
            Some(share_week(fields, this)),
            None,
            lit("Breakdown"),
            breakdown,
            cx,
        ),
        rows::section(n!("Activity"), None, None, lit("Activity"), calendar, cx),
    ]
    .into_iter()
    .chain(summary.map(|summary| rows::card(false, pricing_note(summary, cx), cx)))
    .collect()
}
