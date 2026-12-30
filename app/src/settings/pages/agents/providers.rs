//! The models agents may run on besides their makers' accounts: coding plans,
//! providers paid by the token, models served on this host, and what
//! helpers run on.

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, Anchor, AnyElement, App, AppContext, ClipboardItem, Context, Entity, FontWeight,
    InteractiveElement, IntoElement, ParentElement, SharedString, Styled, Subscription, Window,
};

use serde::de::DeserializeOwned;
use serde::Serialize;
use sikemux_calls::call;
use sikemux_calls::model_providers::Check;
use sikemux_calls::model_providers::CheckParams;
use sikemux_calls::model_providers::ConnectParams;
use sikemux_calls::model_providers::HelperParams;
use sikemux_calls::model_providers::ModelProvider;
use sikemux_calls::model_providers::ProviderParams;
use sikemux_calls::params::NoParams;
use sikemux_calls::vault::{
    OrgEntryParams, OrgLetIn, OrgModelKeyAdd, OrgParams, OrgVaultStatus, ShownOrgModelKey,
    ShownOrgOpener, ShownOrgVault,
};
use sikemux_calls::Call;
use sikemux_view::model_providers::Helper;
use sikemux_view::model_providers::Kind;

use crate::core;
use crate::core::Target;
use crate::icons::Icon;
use crate::settings::rows::{self, Choice};
use crate::settings::Settings;
use crate::theme::{
    Tokens, SPACE_0, SPACE_1, SPACE_2, SPACE_2H, SPACE_4, TEXT_2XS, TEXT_2XS_H, TEXT_XS,
};
use crate::ui::numbers::compact;
use crate::ui::time::{ago, now_ms};
use crate::ui::{self, sign_in, Clicks, MenuRow};
use crate::workbench::Workbench;

/// What a search finds on this page.
pub(in crate::settings) const HELPERS: &[crate::settings::index::Entry] = &[
    crate::settings::index::section(
        crate::settings::index::Page::Models,
        "Helper agents",
        "helpers subagents workers scouts reviewers spawn cheap model paid by provider",
    ),
    crate::settings::index::row(
        crate::settings::index::Page::Models,
        "Helper agents",
        "Helpers run on",
        "helper agent worker scout reviewer subagent",
    ),
    crate::settings::index::row(
        crate::settings::index::Page::Models,
        "Helper agents",
        "Paid by",
        "helper provider account key",
    ),
    crate::settings::index::row(
        crate::settings::index::Page::Models,
        "Helper agents",
        "Model",
        "helper cheap model default",
    ),
];

/// What a search finds on this page.
pub(in crate::settings) const MODELS: &[crate::settings::index::Entry] = &[
    crate::settings::index::section(crate::settings::index::Page::Models, "Connected", "connected providers key replace key disconnect remove starts on context price models address download with agents"),
    crate::settings::index::row(crate::settings::index::Page::Models, "Connected", "Check again", "check tool calls works with agents failed"),
    crate::settings::index::section(crate::settings::index::Page::Models, "Org keys", "the org's keys org vault admin shared key add key"),
    crate::settings::index::row(crate::settings::index::Page::Models, "Org keys", "Add a host", "let a host in code vault"),
    crate::settings::index::row(crate::settings::index::Page::Models, "Org keys", "Reset org vault", "make the vault again reset vault recovery"),
    crate::settings::index::within(crate::settings::Sub::AddModels, crate::settings::index::section(crate::settings::index::Page::Models, "Coding plans", "add models all filter coding plans api keys on this host zai glm zhipu minimax kimi code alibaba qwen volcengine ark xiaomi mimo stepfun tencent china opencode go synthetic ollama subscription plan key claude codex")),
    crate::settings::index::within(crate::settings::Sub::AddModels, crate::settings::index::row(crate::settings::index::Page::Models, "Coding plans", "Custom provider", "add provider custom openai anthropic compatible address")),
    crate::settings::index::within(crate::settings::Sub::AddModels, crate::settings::index::section(crate::settings::index::Page::Models, "API keys", "api providers openrouter baseten together fireworks groq cerebras deepseek moonshot kimi alibaba qwen dashscope volcengine ark doubao xiaomi mimo stepfun tencent hunyuan china mistral vercel api key hosted open models opencode pi omp claude codex")),
    crate::settings::index::within(crate::settings::Sub::AddModels, crate::settings::index::section(crate::settings::index::Page::Models, "On this host", "local models ollama lm studio lmstudio local offline runner download claude codex")),
];

pub struct Fields {
    providers: Vec<ModelProvider>,
    orgs: Vec<ShownOrgVault>,
    /// The org a key is being added for, while its provider and key are being chosen.
    org_adding: Option<OrgAdding>,
    /// The org a host is being let in to, while its code is being pasted into `code`.
    org_letting: Option<String>,
    code: Entity<InputState>,
    helper: Option<Helper>,
    /// The provider whose key is being typed into `key`.
    editing: Option<String>,
    /// The connected provider whose details show under its row.
    open: Option<String>,
    /// The kind of provider the add models view shows, or every kind.
    narrowed: Option<Kind>,
    key: Entity<InputState>,
    busy: Option<String>,
    failure: Option<(String, String)>,
    checking: bool,
    helper_model: Entity<InputState>,
    /// What the add models view is narrowed to.
    finding: Entity<InputState>,
    /// The helper's agent and who pays for it, made again whenever the helper changes.
    helper_choices: Option<(Option<Helper>, Choice, Option<Choice>)>,
    _entering: Vec<Subscription>,
}

struct OrgAdding {
    org: String,
    /// The id and name of each provider offered.
    offered: Vec<(String, String)>,
    picked: String,
}

impl Fields {
    pub fn new(bench: &Workbench, window: &mut Window, cx: &mut Context<Workbench>) -> Self {
        let key = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("Paste the API key or its op:// reference"))
                .masked(true)
        });
        let code = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t!("Paste the code the other host shows"))
        });
        let helper_model = cx.new(|cx| InputState::new(window, cx));
        let finding = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Search providers")));
        let entering = vec![
            super::super::follow_typing(bench, &key, cx),
            cx.subscribe(&key, |bench, _, event: &InputEvent, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    match fields(bench, cx).is_some_and(|fields| fields.org_adding.is_some()) {
                        true => add_org_key(bench, cx),
                        false => connect(bench, cx),
                    }
                }
            }),
            super::super::follow_typing(bench, &code, cx),
            super::super::follow_typing(bench, &finding, cx),
            cx.subscribe(&code, |bench, _, event: &InputEvent, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    let_host_in(bench, cx);
                }
            }),
            cx.subscribe(&helper_model, |bench, model, event: &InputEvent, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    let model = model.read(cx).value().trim().to_owned();
                    save_model(bench, model, cx);
                }
            }),
        ];
        Self {
            providers: Vec::new(),
            orgs: Vec::new(),
            org_adding: None,
            org_letting: None,
            code,
            helper: None,
            editing: None,
            open: None,
            narrowed: None,
            key,
            busy: None,
            failure: None,
            checking: false,
            helper_model,
            finding,
            helper_choices: None,
            _entering: entering,
        }
    }
}

/// Changes the providers and helper as the pages show them, and draws the pages again.
fn change_fields<R>(
    bench: &Workbench,
    cx: &mut App,
    change: impl FnOnce(&mut Fields, &mut Context<Settings>) -> R,
) -> Option<R> {
    super::change_fields(bench, cx, |fields, cx| change(&mut fields.providers, cx))
}

/// The providers and helper, while an agent page is open.
fn fields<'a>(bench: &Workbench, cx: &'a App) -> Option<&'a Fields> {
    Some(&super::fields(bench, cx)?.providers)
}

pub fn read(bench: &Workbench, cx: &mut Context<Workbench>) {
    let asks = bench.asks.clone();
    cx.spawn(async move |bench, cx| {
        let here = core::Target::here(&asks);
        let providers = here
            .request_typed::<call::ModelProviders>(NoParams {})
            .await;
        let helper = here.request_typed::<call::ModelHelper>(NoParams {}).await;
        let orgs = here.request_typed::<call::OrgVaults>(NoParams {}).await;
        let _ = bench.update(cx, |bench, cx| {
            change_fields(bench, cx, |fields, _| {
                fields.providers = providers.unwrap_or_default();
                fields.orgs = orgs.unwrap_or_default();
                fields.helper = helper.ok().flatten();
                fields.checking = false;
                fields.helper_choices = None;
            });
        });
    })
    .detach();
}

/// Runs `method` on provider `id`, then reads the providers again; a failure stays on its row.
fn change<C: Call + 'static>(
    bench: &mut Workbench,
    id: String,
    params: C::Params,
    cx: &mut Context<Workbench>,
) where
    C::Params: Serialize,
    C::Answer: DeserializeOwned + 'static,
{
    change_then::<C>(bench, id, params, cx, |_, _, _| ());
}

/// As `change`, running `then` on the answer once it went through.
fn change_then<C: Call + 'static>(
    bench: &mut Workbench,
    id: String,
    params: C::Params,
    cx: &mut Context<Workbench>,
    then: impl FnOnce(&mut Workbench, C::Answer, &mut Context<Workbench>) + 'static,
) where
    C::Params: Serialize,
    C::Answer: DeserializeOwned + 'static,
{
    change_fields(bench, cx, |fields, _| {
        fields.busy = Some(id.clone());
        fields.failure = None;
    });
    let asked = core::Target::here(&bench.asks).request_typed::<C>(params);
    cx.spawn(async move |bench, cx| {
        let answer = asked.await;
        let _ = bench.update(cx, |bench, cx| {
            change_fields(bench, cx, |fields, _| {
                fields.busy = None;
                match &answer {
                    Ok(_) => {
                        fields.editing = None;
                        fields.org_adding = None;
                        fields.org_letting = None;
                    }
                    Err(message) => fields.failure = Some((id, message.clone())),
                }
            });
            if let Ok(answer) = answer {
                then(bench, answer, cx);
            }
            read(bench, cx);
        });
    })
    .detach();
}

fn connect(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    let Some((id, key)) = fields(bench, cx).and_then(|fields| {
        let key = fields.key.read(cx).value().trim().to_owned();
        Some((fields.editing.clone()?, key)).filter(|(_, key)| !key.is_empty())
    }) else {
        return;
    };
    change::<call::ModelProviderConnect>(bench, id.clone(), ConnectParams { id, key }, cx);
}

fn edit(
    bench: &mut Workbench,
    id: Option<String>,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    change_fields(bench, cx, |fields, cx| {
        fields.editing = id;
        fields.org_adding = None;
        fields.org_letting = None;
        fields.failure = None;
        fields.key.update(cx, |key, cx| {
            key.set_value("", window, cx);
            key.focus(window, cx);
        });
    });
}

/// The model a check asks about: the provider's coding model, else the first a local runner has.
fn checked_model(provider: &ModelProvider) -> Option<String> {
    let served = provider.models.as_ref().and_then(|models| models.first());
    provider.choices.model.as_ref().or(served).cloned()
}

/// Which of Claude Code and Codex a chat can move onto the provider, in words.
fn chats_on(bench: &Workbench, provider: &ModelProvider) -> String {
    let agents: Vec<String> = (provider.agents.iter())
        .map(|agent| bench.agent_name(agent).to_owned())
        .collect();
    match agents.split_last() {
        None => String::new(),
        Some((last, [])) => t!(
            "{agent} chats can run on it from the model picker.",
            agent = last
        ),
        Some((last, rest)) => t!(
            "{agents} and {last} chats can run on it from the model picker.",
            agents = rest.join(", "),
            last = last
        ),
    }
}

/// Context, price per million tokens and tool calls, in a few words. A check outranks
/// what models.dev says.
fn model_words(provider: &ModelProvider, model: &str) -> Vec<String> {
    let name = model.strip_suffix("[1m]").unwrap_or(model);
    let facts = provider.choices.facts.get(name);
    let mut words = Vec::new();
    if let Some(facts) = facts {
        words.push(t!("{size} context", size = compact(facts.context as f64)));
        if let (Some(input), Some(output)) = (facts.input, facts.output) {
            words.push(t!(
                "${input}/${output} per 1M",
                input = input,
                output = output
            ));
        }
    }
    if let Some(check) = provider.checks.get(name) {
        words.push(check_words(check).into());
    } else if let Some(facts) = facts {
        words.push(
            if facts.tool_call {
                t!("lists tool calls")
            } else {
                t!("no tool calls")
            }
            .into(),
        );
    }
    words
}

fn check_words(check: &Check) -> &'static str {
    match check.works {
        true => t!("works with agents"),
        false => t!("tool calls failed"),
    }
}

/// The model it starts on with what models.dev says of it, and each model checked so far.
fn model_lines(provider: &ModelProvider) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(model) = provider.choices.model.as_deref() {
        let words = [vec![model.to_owned()], model_words(provider, model)].concat();
        lines.push(t!("Starts on {model}", model = words.join(" · ")));
    }
    lines.extend(check_lines(provider));
    lines
}

/// Each model checked so far, whether it works with agents, and when it was checked.
fn check_lines(provider: &ModelProvider) -> Vec<String> {
    let mut lines = Vec::new();
    for (model, check) in &provider.checks {
        let day = chrono::DateTime::from_timestamp_millis(check.at as i64)
            .map(|at| {
                at.with_timezone(&chrono::Local)
                    .format("%b %-d, %Y")
                    .to_string()
            })
            .unwrap_or_default();
        lines.push(t!(
            "{model} {result}, {day}",
            model = model,
            result = check_words(check),
            day = day
        ));
    }
    lines
}

fn button(
    id: String,
    label: &'static str,
    variant: ui::Variant,
    disabled: bool,
    this: &Entity<Workbench>,
    run: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
) -> ui::Button {
    let this = this.clone();
    let run = std::rc::Rc::new(run);
    ui::Button::new(SharedString::from(id), label, variant)
        .disabled(disabled)
        .on_click(move |_, window, cx| {
            let run = run.clone();
            this.update(cx, |bench, cx| run(bench, window, cx))
        })
}

fn check_button(
    provider: &ModelProvider,
    busy: bool,
    this: &Entity<Workbench>,
) -> Option<ui::Button> {
    let model = checked_model(provider)?;
    let id = provider.id.clone();
    let label = if busy {
        t!("Checking…")
    } else {
        t!("Check again")
    };
    Some(button(
        format!("provider-check-{id}"),
        label,
        ui::Variant::Outline,
        busy,
        this,
        move |bench, _, cx| {
            change::<call::ModelProviderCheck>(
                bench,
                id.clone(),
                CheckParams {
                    id: id.clone(),
                    model: model.clone(),
                },
                cx,
            )
        },
    ))
}

fn lines(about: Vec<String>, failed: bool, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    div()
        .flex()
        .flex_col()
        .gap(SPACE_0)
        .text_size(crate::theme::ui_text(TEXT_2XS_H))
        .text_color(if failed { t.danger } else { t.text_tertiary })
        .children(about)
        .into_any_element()
}

fn keyed_row(
    bench: &Workbench,
    fields: &Fields,
    provider: &ModelProvider,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let id = provider.id.clone();
    let label = provider.label.clone();
    let connected = provider.connected;
    let editing = fields.editing.as_deref() == Some(id.as_str());
    let busy = fields.busy.as_deref() == Some(id.as_str());
    let failed = fields
        .failure
        .as_ref()
        .filter(|(at, _)| *at == id)
        .map(|(_, message)| message.clone());
    let about = match (&failed, connected) {
        (Some(message), _) => Some(lines(vec![message.clone()], true, cx)),
        (None, true) => {
            let first = format!(
                "{} {}",
                t!("Connected. Agents started from now on can use it."),
                chats_on(bench, provider)
            );
            let added = provider
                .custom
                .then_some(provider.openai.as_str())
                .map(|url| {
                    let url = url.split_once("://").map_or(url, |(_, rest)| rest);
                    t!("Added by you, at {url}", url = url)
                });
            Some(lines(
                [
                    added.into_iter().collect(),
                    vec![first.trim().to_owned()],
                    model_lines(provider),
                ]
                .concat(),
                false,
                cx,
            ))
        }
        (None, false) => None,
    };
    let sign_up = provider.sign_up_url.clone();
    let custom = provider.custom;
    let word = if custom {
        t!("Remove")
    } else {
        t!("Disconnect")
    };
    let controls = div()
        .flex()
        .items_center()
        .gap(SPACE_2)
        .when(connected, |controls| {
            let disconnect = id.clone();
            controls
                .children(check_button(provider, busy, this))
                .child(button(
                    format!("provider-disconnect-{id}"),
                    word,
                    ui::Variant::Outline,
                    busy,
                    this,
                    move |bench, _, cx| {
                        let params = ProviderParams {
                            id: disconnect.clone(),
                        };
                        match custom {
                            true => change::<call::ModelProviderRemove>(
                                bench,
                                disconnect.clone(),
                                params,
                                cx,
                            ),
                            false => change::<call::ModelProviderDisconnect>(
                                bench,
                                disconnect.clone(),
                                params,
                                cx,
                            ),
                        }
                    },
                ))
        })
        .when(!connected && editing, |controls| {
            let empty = fields.key.read(cx).value().trim().is_empty();
            controls
                .child(div().w(px(220.)).child(ui::Field::new(&fields.key)))
                .child(button(
                    format!("provider-cancel-{id}"),
                    t!("Cancel"),
                    ui::Variant::Outline,
                    busy,
                    this,
                    |bench, window, cx| edit(bench, None, window, cx),
                ))
                .child(button(
                    format!("provider-connect-{id}"),
                    if busy {
                        t!("Checking…")
                    } else {
                        t!("Connect")
                    },
                    ui::Variant::Primary,
                    busy || empty,
                    this,
                    |bench, _, cx| connect(bench, cx),
                ))
        })
        .when(!connected && !editing, |controls| {
            let open = id.clone();
            controls
                .child(button(
                    format!("provider-sign-up-{id}"),
                    t!("Get a key"),
                    ui::Variant::Outline,
                    false,
                    this,
                    move |_, _, cx| cx.open_url(&sign_up),
                ))
                .child(button(
                    format!("provider-add-{id}"),
                    t!("Add key"),
                    ui::Variant::Outline,
                    false,
                    this,
                    move |bench, window, cx| edit(bench, Some(open.clone()), window, cx),
                ))
        });
    let mark = provider_mark(&id, connected.then_some(ui::Tone::Ok), cx);
    row(Some(mark), label, about, controls, cx)
}

/// A provider's row: its mark, its name, the lines under it, and its buttons.
fn row(
    mark: Option<AnyElement>,
    label: String,
    about: Option<AnyElement>,
    controls: impl IntoElement,
    cx: &App,
) -> AnyElement {
    let name = div().font_weight(FontWeight::MEDIUM).child(label);
    rows::row_parts(mark, name, about, controls, cx).into_any_element()
}

/// The brand picture of a provider, by its id or the family its id starts with.
fn provider_icon(id: &str) -> Icon {
    let family = match id.split('-').next().unwrap_or(id) {
        "zai" => "zhipu",
        "alibaba" => "bailian",
        "xiaomi" => "xiaomimimo",
        "tencent" => "hunyuan",
        family => family,
    };
    Icon::named(id)
        .or_else(|| Icon::named(family))
        .unwrap_or(Icon::Cube)
}

/// A provider's mark: a dot while it is connected, then its brand on a tile.
fn provider_mark(id: &str, tone: Option<ui::Tone>, cx: &App) -> AnyElement {
    super::lead(tone, super::tile(provider_icon(id), false, cx), cx)
}

/// Checks the provider's model with agents, or looks again for a local runner without one.
fn check_again(
    bench: &mut Workbench,
    id: String,
    model: Option<String>,
    cx: &mut Context<Workbench>,
) {
    match model {
        Some(model) => {
            change::<call::ModelProviderCheck>(bench, id.clone(), CheckParams { id, model }, cx)
        }
        None => {
            change_fields(bench, cx, |fields, _| fields.checking = true);
            read(bench, cx);
        }
    }
}

/// Opens or closes the details under a connected provider's row.
fn toggle_open(bench: &mut Workbench, id: &str, cx: &mut Context<Workbench>) {
    change_fields(bench, cx, |fields, _| {
        let open = fields.open.as_deref() == Some(id);
        fields.open = (!open).then(|| id.to_owned());
        if fields.editing.as_deref() == Some(id) {
            fields.editing = None;
        }
    });
}

fn disconnect(bench: &mut Workbench, id: String, custom: bool, cx: &mut Context<Workbench>) {
    let params = ProviderParams { id: id.clone() };
    match custom {
        true => change::<call::ModelProviderRemove>(bench, id, params, cx),
        false => change::<call::ModelProviderDisconnect>(bench, id, params, cx),
    }
}

/// Opens the provider's details with its key field, to save a new key over the old one.
fn replace_key(bench: &mut Workbench, id: &str, window: &mut Window, cx: &mut Context<Workbench>) {
    change_fields(bench, cx, |fields, _| fields.open = Some(id.to_owned()));
    edit(bench, Some(id.to_owned()), window, cx);
}

/// A provider the person connected: its brand, what kind it is, and a ⋯ menu. It opens to the
/// model it starts on, its key or address, and how it does with agents.
fn connected_row(
    bench: &Workbench,
    fields: &Fields,
    provider: &ModelProvider,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let id = provider.id.clone();
    let local = provider.kind == Kind::Local;
    let open = fields.open.as_deref() == Some(id.as_str());
    let busy = fields.busy.as_deref() == Some(id.as_str()) || (local && fields.checking);
    let failed = (fields.failure.as_ref())
        .filter(|(at, _)| *at == id)
        .map(|(_, message)| message.clone());
    let bad = provider.checks.values().any(|check| !check.works);
    let tone = match (&failed, bad) {
        (Some(_), _) => ui::Tone::Failed,
        (None, true) => ui::Tone::Pending,
        (None, false) => ui::Tone::Ok,
    };
    let kind = match (bad, provider.kind) {
        (true, _) => t!("Tool calls failed"),
        (false, Kind::Plan) => t!("Plan"),
        (false, Kind::Api) => t!("API key"),
        (false, Kind::Local) => t!("On this host"),
    };
    let menu = {
        let this = this.clone();
        let (id, model, local, custom) =
            (id.clone(), checked_model(provider), local, provider.custom);
        let trigger = ui::IconButton::new(
            SharedString::from(format!("provider-more-{id}")),
            Icon::More,
            t!("More"),
        );
        ui::menu_button(
            SharedString::from(format!("provider-menu-{id}")),
            Anchor::BottomRight,
            trigger,
            move |mut popup, _, cx| {
                let (checking, checked, model) = (this.clone(), id.clone(), model.clone());
                popup = popup.item(
                    MenuRow::new(t!("Check again"))
                        .icon(Icon::Refresh)
                        .item(cx)
                        .disabled(busy)
                        .on_click(move |_, _, cx| {
                            let (id, model) = (checked.clone(), model.clone());
                            checking.update(cx, |bench, cx| check_again(bench, id, model, cx))
                        }),
                );
                if !local {
                    let (replacing, id) = (this.clone(), id.clone());
                    popup = popup.item(
                        MenuRow::new(t!("Replace key…"))
                            .icon(Icon::Key)
                            .item(cx)
                            .on_click(move |_, window, cx| {
                                replacing
                                    .update(cx, |bench, cx| replace_key(bench, &id, window, cx))
                            }),
                    );
                }
                let (removing, removed) = (this.clone(), id.clone());
                popup.separator().item(
                    MenuRow::new(if custom {
                        t!("Remove")
                    } else {
                        t!("Disconnect")
                    })
                    .icon(if custom { Icon::Trash } else { Icon::Unlink })
                    .danger(true)
                    .item(cx)
                    .disabled(busy)
                    .on_click(move |_, _, cx| {
                        let id = removed.clone();
                        removing.update(cx, |bench, cx| disconnect(bench, id, custom, cx))
                    }),
                )
            },
        )
    };
    let controls = div()
        .flex()
        .items_center()
        .gap(SPACE_2)
        .child(
            div()
                .text_size(crate::theme::ui_text(TEXT_2XS_H))
                .text_color(if bad { t.warn } else { t.text_tertiary })
                .child(kind),
        )
        .child(rows::chevron(format!("provider-chevron-{id}"), open, cx))
        .child(super::kept_menu(format!("provider-menu-holder-{id}"), menu));
    let about = failed.map(|message| rows::about_line(message.into(), t.danger));
    let toggle = this.clone();
    let toggled = id.clone();
    div()
        .child(
            div()
                .id(SharedString::from(format!("provider-row-{id}")))
                .hover(|row| row.bg(t.surface_hover))
                .clicks(move |_, _, cx| {
                    toggle.update(cx, |bench, cx| toggle_open(bench, &toggled, cx))
                })
                .child(row(
                    Some(provider_mark(&id, Some(tone), cx)),
                    provider.label.clone(),
                    about,
                    controls,
                    cx,
                )),
        )
        .when(open, |shown| {
            shown.child(details(bench, fields, provider, busy, this, cx))
        })
        .into_any_element()
}

/// What an opened provider row shows: the model it starts on, its key or address and models,
/// and whether its models work with agents.
fn details(
    bench: &Workbench,
    fields: &Fields,
    provider: &ModelProvider,
    busy: bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let id = provider.id.clone();
    let quiet = |text: String| {
        div()
            .text_size(crate::theme::ui_text(TEXT_2XS_H))
            .text_color(t.text_tertiary)
            .child(text)
            .into_any_element()
    };
    let mono = |text: String| {
        div()
            .truncate()
            .font_family(crate::theme::mono_font())
            .child(text)
            .into_any_element()
    };
    let gap = || div().flex_1().into_any_element();
    let address = (provider.openai.split_once("://"))
        .map_or(provider.openai.as_str(), |(_, rest)| rest)
        .trim_end_matches('/')
        .to_owned();
    let mut parts: Vec<(SharedString, AnyElement)> = Vec::new();
    if let Some(model) = provider.choices.model.as_deref() {
        parts.push((
            t!("Starts on").into(),
            div()
                .flex()
                .items_center()
                .gap(SPACE_2)
                .child(mono(model.to_owned()))
                .child(quiet(model_words(provider, model).join(" · ")))
                .into_any_element(),
        ));
    }
    match provider.kind {
        Kind::Local => {
            parts.push((t!("Address").into(), mono(address)));
            let models: Vec<&str> = (provider.models.iter().flatten())
                .map(String::as_str)
                .collect();
            let listed = match models.is_empty() {
                true => quiet(t!("None downloaded yet").into()),
                false => div().child(models.join(", ")).into_any_element(),
            };
            let sign_up = provider.sign_up_url.clone();
            parts.push((
                t!("Models").into(),
                div()
                    .flex()
                    .flex_1()
                    .items_center()
                    .gap(SPACE_2)
                    .child(listed)
                    .child(gap())
                    .when(!provider.custom, |models| {
                        models.child(button(
                            format!("runner-download-{id}"),
                            t!("Download…"),
                            ui::Variant::Ghost,
                            false,
                            this,
                            move |_, _, cx| cx.open_url(&sign_up),
                        ))
                    })
                    .into_any_element(),
            ));
        }
        _ => {
            if provider.custom {
                parts.push((t!("Address").into(), mono(address)));
            }
            let editing = fields.editing.as_deref() == Some(id.as_str());
            let key = match editing {
                true => {
                    let empty = fields.key.read(cx).value().trim().is_empty();
                    div()
                        .flex()
                        .flex_1()
                        .items_center()
                        .gap(SPACE_2)
                        .child(div().flex_1().min_w_0().child(ui::Field::new(&fields.key)))
                        .child(button(
                            format!("provider-cancel-{id}"),
                            t!("Cancel"),
                            ui::Variant::Ghost,
                            busy,
                            this,
                            |bench, window, cx| edit(bench, None, window, cx),
                        ))
                        .child(button(
                            format!("provider-connect-{id}"),
                            if busy { t!("Checking…") } else { t!("Save") },
                            ui::Variant::Primary,
                            busy || empty,
                            this,
                            |bench, _, cx| connect(bench, cx),
                        ))
                }
                false => {
                    let replacing = id.clone();
                    div()
                        .flex()
                        .flex_1()
                        .items_center()
                        .gap(SPACE_2)
                        .child(quiet(t!("Saved on this host").into()))
                        .child(gap())
                        .child(button(
                            format!("provider-replace-{id}"),
                            t!("Replace…"),
                            ui::Variant::Ghost,
                            busy,
                            this,
                            move |bench, window, cx| replace_key(bench, &replacing, window, cx),
                        ))
                }
            };
            parts.push((t!("Key").into(), key.into_any_element()));
        }
    }
    let said: Vec<String> = [chats_on(bench, provider)]
        .into_iter()
        .filter(|line| !line.is_empty())
        .chain(check_lines(provider))
        .collect();
    let model = checked_model(provider);
    parts.push((
        t!("With agents").into(),
        div()
            .flex()
            .flex_1()
            .items_center()
            .gap(SPACE_2)
            .child(div().flex_1().min_w_0().child(lines(said, false, cx)))
            .child(button(
                format!("provider-check-{id}"),
                if busy {
                    t!("Checking…")
                } else {
                    t!("Check again")
                },
                ui::Variant::Ghost,
                busy,
                this,
                move |bench, _, cx| check_again(bench, id.clone(), model.clone(), cx),
            ))
            .into_any_element(),
    ));
    super::inset(parts, cx)
}

fn local_row(
    bench: &Workbench,
    fields: &Fields,
    provider: &ModelProvider,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let id = provider.id.clone();
    let label = provider.label.clone();
    let connected = provider.connected;
    let busy = fields.busy.as_deref() == Some(id.as_str());
    let models: Vec<&str> = (provider.models.iter().flatten())
        .map(String::as_str)
        .collect();
    let about = match (connected, models.is_empty()) {
        (false, _) => {
            let host = (provider.openai.split("://").nth(1))
                .and_then(|rest| rest.split('/').next())
                .unwrap_or_default();
            vec![t!("Nothing is answering at {host}.", host = host)]
        }
        (true, true) => vec![t!("Running, with no models downloaded yet.").into()],
        (true, false) => [
            vec![format!(
                "{} {}",
                t!("Running with {models}.", models = models.join(", ")),
                chats_on(bench, provider)
            )
            .trim()
            .to_owned()],
            model_lines(provider),
        ]
        .concat(),
    };
    let failed = fields
        .failure
        .as_ref()
        .filter(|(at, _)| *at == id)
        .map(|(_, message)| message.clone());
    let about = match failed {
        Some(message) => lines(vec![message], true, cx),
        None => lines(about, false, cx),
    };
    let sign_up = provider.sign_up_url.clone();
    let checking = fields.checking;
    let custom = provider.custom;
    let controls = div()
        .flex()
        .items_center()
        .gap(SPACE_2)
        .when(!connected && !custom, |controls| {
            controls.child(button(
                format!("runner-download-{id}"),
                t!("Download"),
                ui::Variant::Outline,
                false,
                this,
                move |_, _, cx| cx.open_url(&sign_up),
            ))
        })
        .when(connected, |controls| {
            controls.children(check_button(provider, busy, this))
        })
        .when(!custom, |controls| {
            controls.child(button(
                format!("runner-again-{id}"),
                if checking {
                    t!("Checking…")
                } else {
                    t!("Check again")
                },
                ui::Variant::Outline,
                checking,
                this,
                |bench, _, cx| {
                    change_fields(bench, cx, |fields, _| fields.checking = true);
                    read(bench, cx);
                },
            ))
        })
        .when(custom, |controls| {
            let removing = id.clone();
            controls.child(button(
                format!("runner-remove-{id}"),
                t!("Remove"),
                ui::Variant::Outline,
                busy,
                this,
                move |bench, _, cx| {
                    change::<call::ModelProviderRemove>(
                        bench,
                        removing.clone(),
                        ProviderParams {
                            id: removing.clone(),
                        },
                        cx,
                    )
                },
            ))
        });
    let mark = provider_mark(&id, connected.then_some(ui::Tone::Ok), cx);
    row(Some(mark), label, Some(about), controls, cx)
}

fn start_org_add(
    bench: &mut Workbench,
    org: String,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    let Some(fields) = fields(bench, cx) else {
        return;
    };
    let held: Vec<&str> = (fields.orgs.iter())
        .filter(|vault| vault.org == org)
        .flat_map(|vault| vault.model_keys.iter().map(|key| key.provider.as_str()))
        .collect();
    let offered: Vec<(String, String)> = (fields.providers.iter())
        .filter(|provider| {
            provider.kind != Kind::Local && provider.org.is_none() && !provider.custom
        })
        .filter(|provider| !held.contains(&provider.id.as_str()))
        .map(|provider| (provider.id.clone(), provider.label.clone()))
        .collect();
    change_fields(bench, cx, |fields, cx| {
        fields.editing = None;
        fields.failure = None;
        fields.org_letting = None;
        fields.org_adding = Some(OrgAdding {
            org,
            picked: offered
                .first()
                .map(|(id, _)| id.clone())
                .unwrap_or_default(),
            offered,
        });
        fields.key.update(cx, |key, cx| {
            key.set_value("", window, cx);
            key.focus(window, cx);
        });
    });
}

fn add_org_key(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    let Some(params) = fields(bench, cx).and_then(|fields| {
        let adding = fields.org_adding.as_ref()?;
        let key = fields.key.read(cx).value().trim().to_owned();
        Some(OrgModelKeyAdd {
            org: adding.org.clone(),
            provider: Some(adding.picked.clone()).filter(|id| !id.is_empty())?,
            key,
        })
        .filter(|params| !params.key.is_empty())
    }) else {
        return;
    };
    let id = format!("org-add-{}", params.org);
    change::<call::OrgModelKeyAdd>(bench, id, params, cx);
}

fn org_key_row(
    bench: &Workbench,
    fields: &Fields,
    vault: &ShownOrgVault,
    key: &ShownOrgModelKey,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let provider = (fields.providers.iter()).find(|provider| provider.id == key.route);
    let label = provider.map_or_else(
        || format!("{} ({})", key.label, vault.name),
        |provider| provider.label.clone(),
    );
    let busy = fields.busy.as_deref() == Some(key.route.as_str());
    let failed = (fields.failure.as_ref())
        .filter(|(at, _)| *at == key.route)
        .map(|(_, message)| message.clone());
    let models = provider.map(model_lines).unwrap_or_default();
    let about = match (failed, vault.active, vault.writes) {
        (Some(message), _, _) => lines(vec![message], true, cx),
        (None, false, _) => lines(vec![t!("Paused").into()], false, cx),
        (None, true, true) => {
            let chats = provider.map(|provider| chats_on(bench, provider));
            let first = t!("Connected for everyone in {org}.", org = vault.name);
            let first = format!("{first} {}", chats.unwrap_or_default());
            lines([vec![first.trim().to_owned()], models].concat(), false, cx)
        }
        (None, true, false) => {
            let first = t!(
                "{org}'s admins change the key of {provider}.",
                org = vault.name,
                provider = label
            );
            lines([vec![first], models].concat(), false, cx)
        }
    };
    let controls = div()
        .flex()
        .items_center()
        .gap(SPACE_2)
        .when(vault.active && vault.writes, |controls| {
            let params = OrgEntryParams {
                org: vault.org.clone(),
                id: key.id.clone(),
            };
            let route = key.route.clone();
            controls
                .children(provider.and_then(|provider| check_button(provider, busy, this)))
                .child(button(
                    format!("org-key-remove-{route}"),
                    t!("Remove"),
                    ui::Variant::Outline,
                    busy,
                    this,
                    move |bench, _, cx| {
                        let params = OrgEntryParams {
                            org: params.org.clone(),
                            id: params.id.clone(),
                        };
                        change::<call::OrgModelKeyRemove>(bench, route.clone(), params, cx)
                    },
                ))
        })
        .when(vault.active && !vault.writes, |controls| {
            controls.child(ui::icon(crate::icons::Icon::Lock, 14.).text_color(t.text_tertiary))
        });
    let tone = match vault.active {
        true => ui::Tone::Ok,
        false => ui::Tone::Idle,
    };
    let mark = super::lead(
        Some(tone),
        super::tile(provider_icon(&key.provider), !vault.active, cx),
        cx,
    );
    row(Some(mark), label, Some(about), controls, cx)
}

fn start_let_in(
    bench: &mut Workbench,
    org: String,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    change_fields(bench, cx, |fields, cx| {
        fields.editing = None;
        fields.failure = None;
        fields.org_adding = None;
        fields.org_letting = Some(org);
        fields.code.update(cx, |code, cx| {
            code.set_value("", window, cx);
            code.focus(window, cx);
        });
    });
}

fn let_host_in(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    let Some((params, name)) = fields(bench, cx).and_then(|fields| {
        let org = fields.org_letting.clone()?;
        let code = fields.code.read(cx).value().trim().to_owned();
        let vault = fields.orgs.iter().find(|vault| vault.org == org)?;
        let name = vault.name.clone();
        Some((OrgLetIn { org, code }, name)).filter(|(params, _)| !params.code.is_empty())
    }) else {
        return;
    };
    let id = let_in_id(&params.org);
    change_then::<call::OrgVaultLetIn>(bench, id, params, cx, move |bench, answer, cx| {
        let said = match (answer.computer, answer.member) {
            (Some(host), Some(member)) => t!(
                "Let in {member}'s {host}. {org}'s vault opens there shortly.",
                member = member,
                host = host,
                org = name
            ),
            (Some(host), None) => t!(
                "Let in {host}. {org}'s vault opens there shortly.",
                host = host,
                org = name
            ),
            (None, Some(member)) => t!(
                "Let in a host of {member}'s. {org}'s vault opens there shortly.",
                member = member,
                org = name
            ),
            (None, None) => t!("Let in. {org}'s vault opens there shortly.", org = name),
        };
        bench.notify(crate::toast::success(said), cx);
    });
}

fn let_in_id(org: &str) -> String {
    format!("org-let-in-{org}")
}

/// An entry that does not open here, which an owner or admin may remove.
fn unreadable_row(
    fields: &Fields,
    vault: &ShownOrgVault,
    id: &str,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let busy_id = format!("org-unreadable-{id}");
    let busy = fields.busy.as_deref() == Some(busy_id.as_str());
    let failed = (fields.failure.as_ref())
        .filter(|(at, _)| *at == busy_id)
        .map(|(_, message)| lines(vec![message.clone()], true, cx));
    let about = failed.unwrap_or_else(|| {
        let said = t!(
            "Remove it, then add it again. {org}'s vault key isn't replaced until then.",
            org = vault.name
        );
        lines(vec![said], false, cx)
    });
    let (org, id) = (vault.org.clone(), id.to_owned());
    let controls = button(
        busy_id.clone(),
        t!("Remove"),
        ui::Variant::Outline,
        busy,
        this,
        move |bench, _, cx| {
            let params = OrgEntryParams {
                org: org.clone(),
                id: id.clone(),
            };
            change::<call::OrgModelKeyRemove>(bench, busy_id.clone(), params, cx)
        },
    );
    row(
        None,
        t!("A key that doesn't open here").to_owned(),
        Some(about),
        controls,
        cx,
    )
}

/// What this host shows while it waits, to be pasted on a host that holds the vault.
fn code_row(vault: &ShownOrgVault, code: &str, this: &Entity<Workbench>, cx: &App) -> AnyElement {
    let copied = code.to_owned();
    div()
        .flex()
        .items_center()
        .gap(SPACE_2)
        .px(SPACE_4)
        .pb(SPACE_2H)
        .child(super::super::account_vault::key_box(code, cx))
        .child(button(
            format!("org-code-copy-{}", vault.org),
            t!("Copy"),
            ui::Variant::Outline,
            false,
            this,
            move |bench, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
                bench.notify(crate::toast::success(t!("Copied")), cx);
            },
        ))
        .into_any_element()
}

fn close_org_dialog(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    change_fields(bench, cx, |fields, _| {
        fields.org_adding = None;
        fields.org_letting = None;
        fields.failure = None;
    });
}

/// The box that adds a key to an org's vault or lets a host in to it, while either is under way.
pub(super) fn org_dialog(
    bench: &Workbench,
    this: &Entity<Workbench>,
    cx: &mut App,
) -> Option<AnyElement> {
    let (screen, answer) = match let_in_screen(bench, this, cx) {
        Some(screen) => (
            screen,
            let_host_in as fn(&mut Workbench, &mut Context<Workbench>),
        ),
        None => (key_add_screen(bench, this, cx)?, add_org_key as _),
    };
    let screen = screen.child(sign_in::links().child(
        sign_in::link("org-dialog-cancel", t!("Cancel"), cx).clicks({
            let this = this.clone();
            move |_, _, cx| this.update(cx, close_org_dialog)
        }),
    ));
    let (answering, closing) = (this.clone(), this.clone());
    let yes: ui::dialog::Answer = std::rc::Rc::new(move |_, cx| answering.update(cx, answer));
    let no: ui::dialog::Answer =
        std::rc::Rc::new(move |_, cx| closing.update(cx, close_org_dialog));
    let body = div().px(px(4.)).pt(px(4.)).child(screen);
    Some(ui::dialog::floating(px(440.), body, yes, no).into_any_element())
}

fn let_in_screen(
    bench: &Workbench,
    this: &Entity<Workbench>,
    cx: &mut App,
) -> Option<sign_in::Screen> {
    let fields = fields(bench, cx)?;
    let org = fields.org_letting.as_ref()?;
    let vault = fields.orgs.iter().find(|vault| vault.org == *org)?;
    let id = let_in_id(org);
    let busy = fields.busy.as_deref() == Some(id.as_str());
    let failed = (fields.failure.as_ref())
        .filter(|(at, _)| *at == id)
        .map(|(_, message)| sign_in::error(message.clone(), cx));
    let empty = fields.code.read(cx).value().trim().is_empty();
    let lede = match vault.writes {
        true => t!(
            "Only paste a code you copied yourself, or that a member of {org} gave you directly. The host it names can then read every key in the vault.",
            org = vault.name
        ),
        false => t!(
            "Only paste a code you copied from another of your hosts. The host it names can then read every key in {org}'s vault.",
            org = vault.name
        ),
    };
    let screen = sign_in::Screen::new(
        "org-let-in",
        ui::org_mark(&vault.name, &vault.org, 26., cx).into_any_element(),
        t!("Add a host to {org}'s vault", org = vault.name),
    )
    .lede(lede)
    .child(sign_in::Field::new(t!("Code"), &fields.code).mono())
    .children(failed)
    .child(
        ui::Button::new(
            "org-let-in-go",
            if busy {
                t!("Letting in…")
            } else {
                t!("Let in")
            },
            ui::Variant::Primary,
        )
        .wide()
        .disabled(busy || empty)
        .on_click({
            let this = this.clone();
            move |_, _, cx| this.update(cx, let_host_in)
        }),
    );
    Some(screen)
}

fn key_add_screen(
    bench: &Workbench,
    this: &Entity<Workbench>,
    cx: &mut App,
) -> Option<sign_in::Screen> {
    let fields = fields(bench, cx)?;
    let adding = fields.org_adding.as_ref()?;
    let vault = (fields.orgs.iter()).find(|vault| vault.org == adding.org)?;
    let t = Tokens::get(cx).clone();
    let id = format!("org-add-{}", vault.org);
    let busy = fields.busy.as_deref() == Some(id.as_str());
    let failed = (fields.failure.as_ref())
        .filter(|(at, _)| *at == id)
        .map(|(_, message)| sign_in::error(message.clone(), cx));
    let empty = fields.key.read(cx).value().trim().is_empty() || adding.offered.is_empty();
    let mark = crate::icons::Icon::named(&adding.picked).map_or_else(
        || ui::org_mark(&vault.name, &vault.org, 26., cx).into_any_element(),
        |icon| ui::picture(icon, 26., t.text_primary).into_any_element(),
    );
    let screen = sign_in::Screen::new(
        "org-key-add",
        mark,
        t!("Add a key for {org}", org = vault.name),
    )
    .lede(t!(
        "Everyone in {org} can run agents on this key. Nobody sees it.",
        org = vault.name
    ))
    .child(sign_in::pick(
        "org-key-provider",
        (adding.offered.iter())
            .find(|(id, _)| *id == adding.picked)
            .map(|(_, name)| name.clone())
            .unwrap_or_default(),
        (adding.offered.iter())
            .map(|(id, name)| ui::Pick::new(id.clone(), name.clone()))
            .collect(),
        Some(adding.picked.clone().into()),
        busy,
        {
            let this = this.clone();
            move |key, _, cx| {
                let provider = key.to_string();
                this.update(cx, |bench, cx| {
                    change_fields(bench, cx, |fields, _| {
                        if let Some(adding) = &mut fields.org_adding {
                            adding.picked = provider;
                        }
                    });
                })
            }
        },
        cx,
    ))
    .child(sign_in::Field::new(t!("API key"), &fields.key).mono())
    .children(failed)
    .child(
        ui::Button::new(
            "org-key-connect",
            if busy {
                t!("Checking…")
            } else {
                t!("Add key")
            },
            ui::Variant::Primary,
        )
        .wide()
        .disabled(busy || empty)
        .on_click({
            let this = this.clone();
            move |_, _, cx| this.update(cx, add_org_key)
        }),
    );
    Some(screen)
}

/// An org's keys, while there are any to show or its admin may add one. It also says when the
/// vault is shut here or was just made again, and lets another host in.
fn org_group(
    bench: &Workbench,
    fields: &Fields,
    vault: &ShownOrgVault,
    flash: bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> Option<AnyElement> {
    let keys: Vec<&ShownOrgModelKey> = vault.model_keys.iter().collect();
    let waiting = vault.status == OrgVaultStatus::Waiting;
    let adds = vault.writes && !waiting;
    let remade = (vault.remade_at).filter(|at| !waiting && now_ms().saturating_sub(*at) < WEEK_MS);
    let full = vault.full.clone();
    let failed = vault.failed.clone().filter(|_| full.is_none());
    let lets_in = vault.active && vault.status == OrgVaultStatus::Open && full.is_none();
    let unreadable = vault.unreadable.iter();
    let removes = unreadable.clone().next().is_some();
    if keys.is_empty() && !waiting && !adds && !lets_in && !removes && full.is_none() {
        return None;
    }
    let sub = match (vault.active, vault.writes) {
        (false, _) => t!(
            "{org}'s plan has lapsed, so its keys are paused and no chat can pick them. Nothing was deleted: they come back when an owner renews.",
            org = vault.name
        ),
        (true, _) => t!(
            "Everyone in {org} can run agents on these keys. Nobody sees them.",
            org = vault.name
        ),
    };
    let note = |words: Vec<String>, failed: bool| {
        div()
            .px(SPACE_4)
            .py(SPACE_2H)
            .child(lines(words, failed, cx))
    };
    let shut = match vault.writes {
        true if vault.openers.is_empty() => t!(
            "Not open on this host. Paste this code once under Add a host on one of your hosts that has it, or give it privately to another of {org}'s owners or admins to paste.",
            org = vault.name
        ),
        true => t!("Not open on this host. Paste this code once under Add a host on one of these hosts, and it opens with every key kept. If that's someone else's, give them the code privately.").to_owned(),
        false => t!(
            "Not open on this host. Paste this code once under Add a host on another of your hosts that has it, or give it privately to one of {org}'s owners or admins to paste.",
            org = vault.name
        ),
    };
    let after = remade.map(|at| match vault.writes {
        true => t!(
            "Made again {when}. Add the org's keys again. Shared projects' rules come back as members share theirs again.",
            when = when(at)
        ),
        false => t!(
            "An admin made {org}'s vault again {when}. Its keys come back as admins add them. Rules you wrote for shared projects are kept as Only you; share them again with a tap.",
            org = vault.name,
            when = when(at)
        ),
    });
    let asks = waiting && full.is_none();
    let remaking = asks && vault.writes;
    let body = div()
        .when(asks, |body| body.child(note(vec![shut], false)))
        .children(
            (vault.code.as_deref())
                .filter(|_| waiting)
                .map(|code| code_row(vault, code, this, cx)),
        )
        .children(after.map(|after| note(vec![after], false)))
        .children(full.map(|full| note(vec![full], true)))
        .children(failed.map(|failed| note(vec![failed], true)))
        .when(remaking, |body| {
            body.children(vault.openers.iter().map(|opener| opener_row(opener, cx)))
                .child(remake_note(fields, vault, cx))
        })
        .children(
            keys.iter()
                .map(|key| org_key_row(bench, fields, vault, key, this, cx)),
        )
        .children(unreadable.map(|id| unreadable_row(fields, vault, id, this, cx)));
    let lapsed = (!vault.active).then(|| t!("Plan lapsed").to_owned());
    let meta = [
        Some(vault.name.clone()),
        lapsed,
        (!keys.is_empty()).then(|| keys.len().to_string()),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ");
    let action = div()
        .flex()
        .items_center()
        .gap(SPACE_1)
        .when(adds, |action| action.child(org_add_button(vault, this)))
        .when(lets_in || remaking, |action| {
            action.child(org_menu(fields, vault, lets_in, remaking, this))
        });
    Some(rows::section_with(
        n!("Org keys"),
        Some(meta.into()),
        Some(action.into_any_element()),
        Some(sub.into()),
        flash,
        body,
        cx,
    ))
}

fn org_add_button(vault: &ShownOrgVault, this: &Entity<Workbench>) -> AnyElement {
    let org = vault.org.clone();
    button(
        format!("org-key-add-{org}"),
        t!("Add key"),
        ui::Variant::Outline,
        false,
        this,
        move |bench, window, cx| start_org_add(bench, org.clone(), window, cx),
    )
    .icon(crate::icons::Icon::Plus)
    .into_any_element()
}

/// The org's ⋯ menu: let another host in to its vault, and make the vault again while it waits.
fn org_menu(
    fields: &Fields,
    vault: &ShownOrgVault,
    lets_in: bool,
    remaking: bool,
    this: &Entity<Workbench>,
) -> AnyElement {
    let org = vault.org.clone();
    let remake_id = format!("org-remake-{org}");
    let resets = vault.remakes && fields.busy.as_deref() != Some(remake_id.as_str());
    let this = this.clone();
    let vault = vault.clone();
    let trigger = ui::IconButton::new(
        SharedString::from(format!("org-more-{org}")),
        crate::icons::Icon::More,
        t!("More"),
    );
    ui::menu_button(
        SharedString::from(format!("org-menu-{org}")),
        Anchor::BottomRight,
        trigger,
        move |mut popup, _, cx| {
            if lets_in {
                let (this, org) = (this.clone(), vault.org.clone());
                popup = popup.item(
                    MenuRow::new(t!("Add a host…"))
                        .icon(crate::icons::Icon::Laptop)
                        .item(cx)
                        .on_click(move |_, window, cx| {
                            let org = org.clone();
                            this.update(cx, |bench, cx| start_let_in(bench, org, window, cx))
                        }),
                );
            }
            if remaking {
                let (this, vault) = (this.clone(), vault.clone());
                if lets_in {
                    popup = popup.separator();
                }
                popup = popup.item(
                    MenuRow::new(t!("Reset org vault…"))
                        .icon(crate::icons::Icon::Resume)
                        .danger(true)
                        .item(cx)
                        .disabled(!resets)
                        .on_click(move |_, _, cx| {
                            this.update(cx, |bench, cx| remake(bench, &vault, cx))
                        }),
                );
            }
            popup
        },
    )
    .into_any_element()
}

/// How long the notes about a vault made again stay up.
const WEEK_MS: u64 = 7 * 86_400_000;

/// When something happened, to end a sentence: `just now` or `3d ago`.
fn when(at: u64) -> String {
    match now_ms().saturating_sub(at) < 60_000 {
        true => t!("just now").into(),
        false => ago(at),
    }
}

/// A host that could open the org's vault for this one: whose it is and when it was last online.
fn opener_row(opener: &ShownOrgOpener, cx: &App) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let whose = match (opener.yours, &opener.whose, opener.owner) {
        (true, _, _) => Some(t!("Yours").to_owned()),
        (false, Some(name), true) => Some(t!("{name}'s, the owner", name = name)),
        (false, Some(name), false) => Some(t!("{name}'s, an admin", name = name)),
        (false, None, _) => None,
    };
    let seen = match (opener.online, opener.last_online, whose.is_some()) {
        (true, _, true) => t!("online now").to_owned(),
        (true, _, false) => t!("Online now").to_owned(),
        (false, Some(at), true) => t!("last online {ago}", ago = when(at)),
        (false, Some(at), false) => t!("Last online {ago}", ago = when(at)),
        (false, None, true) => t!("not online since it was linked").to_owned(),
        (false, None, false) => t!("Not online since it was linked").to_owned(),
    };
    let about = match whose {
        Some(whose) => format!("{whose} · {seen}"),
        None => seen,
    };
    let mark = ui::icon(crate::icons::Icon::Laptop, crate::theme::ROW_GLYPH)
        .text_color(if opener.online {
            t.host
        } else {
            t.text_tertiary
        })
        .into_any_element();
    row(
        Some(mark),
        opener.host.clone(),
        Some(lines(vec![about], false, cx)),
        div(),
        cx,
    )
}

/// When making the org's vault again costs nothing, and why it failed if it did.
fn remake_note(fields: &Fields, vault: &ShownOrgVault, cx: &App) -> AnyElement {
    let id = format!("org-remake-{}", vault.org);
    let online = vault.openers.iter().find(|opener| opener.online);
    let about = vec![match (online, vault.openers.is_empty()) {
        (Some(opener), _) => t!(
            "{host} is online. Paste this host's code there and nothing is lost.",
            host = opener.host
        ),
        (None, false) => {
            t!("Only reset the org vault if none of these hosts is coming back.").to_owned()
        }
        (None, true) => {
            t!("Only reset the org vault if no host that has it is coming back.").to_owned()
        }
    }];
    let failed = (fields.failure.as_ref())
        .filter(|(at, _)| *at == id)
        .map(|(_, message)| lines(vec![message.clone()], true, cx));
    div()
        .px(SPACE_4)
        .py(SPACE_2H)
        .flex()
        .flex_col()
        .gap(SPACE_0)
        .child(lines(about, false, cx))
        .children(failed)
        .into_any_element()
}

/// Asks, then makes the org's vault again.
fn remake(bench: &mut Workbench, vault: &ShownOrgVault, cx: &mut Context<Workbench>) {
    let id = format!("org-remake-{}", vault.org);
    let org = vault.org.clone();
    let wake = (vault.openers.iter())
        .max_by_key(|opener| opener.last_online)
        .map(|opener| (opener.host.clone(), opener.last_online));
    let lost: Vec<String> = (vault.openers.iter())
        .map(|opener| opener.host.clone())
        .collect();
    bench.confirm(
        t!("Reset {org}'s vault?", org = vault.name),
        remake_said(wake.as_ref(), &lost),
        t!("Reset"),
        true,
        move |bench, yes, _, cx| {
            if yes {
                change::<call::OrgVaultRemake>(
                    bench,
                    id.clone(),
                    OrgParams { org: org.clone() },
                    cx,
                );
            }
        },
        cx,
    );
}

/// What making the vault again costs, naming the host that could spare it.
fn remake_said(wake: Option<&(String, Option<u64>)>, hosts: &[String]) -> String {
    let wake = wake.map(|(host, seen)| match seen {
        Some(at) => t!(
            "Do this only if no host that has it is coming back. Pasting this host's code on {host}, last online {ago}, opens the vault here with nothing lost.",
            host = host,
            ago = when(*at)
        ),
        None => t!(
            "Do this only if no host that has it is coming back. Pasting this host's code on {host} opens the vault here with nothing lost.",
            host = host
        ),
    });
    let gone = match hosts {
        [] => t!("Every host loses its copy if one comes back.").to_owned(),
        [host] => t!(
            "Every host loses its copy, {host} too if it comes back.",
            host = host
        ),
        _ => t!(
            "Every host loses its copy, {hosts} too if they come back.",
            hosts = hosts.join(", ")
        ),
    };
    [
        wake.unwrap_or_else(|| t!("Do this only if no host that has it is coming back.").to_owned()),
        t!("The org's model keys are gone; an admin adds them again.").to_owned(),
        t!("Shared projects lose their rules. Each member keeps the rules they wrote, as Only you on a host that still has them, and can share them again with a tap. What members already sent stays waiting.").to_owned(),
        gone,
    ]
    .join("\n")
}

fn save_helper(bench: &mut Workbench, helper: Option<Helper>, cx: &mut Context<Workbench>) {
    change_fields(bench, cx, |fields, _| fields.helper = helper.clone());
    Target::here(&bench.asks).call_typed::<call::SetModelHelper>(HelperParams { helper });
}

fn save_model(bench: &mut Workbench, model: String, cx: &mut Context<Workbench>) {
    let Some(mut helper) = fields(bench, cx).and_then(|fields| fields.helper.clone()) else {
        return;
    };
    if helper.model.as_deref().unwrap_or_default() == model {
        return;
    }
    helper.model = Some(model).filter(|model| !model.is_empty());
    save_helper(bench, Some(helper), cx);
}

/// The agents a chat can run as, by id and name.
fn chat_agents(bench: &Workbench) -> Vec<(String, String)> {
    bench
        .reads
        .catalog
        .agents()
        .filter(|kind| kind.chat.is_some())
        .map(|kind| (kind.kind.clone(), kind.label.clone()))
        .collect()
}

/// Whether the helper's dropdowns were made for another helper than the one chosen now.
pub(super) fn stale(fields: &Fields) -> bool {
    (fields.helper_choices.as_ref()).is_none_or(|(made_for, _, _)| *made_for != fields.helper)
}

/// Makes the helper's dropdowns again for the helper as it is now.
pub(in crate::settings::pages) fn rebuild_choices(
    bench: &mut Workbench,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    let Some(helper) = fields(bench, cx).map(|fields| fields.helper.clone()) else {
        return;
    };
    let agents = chat_agents(bench);
    let agent = helper.as_ref().map(|helper| helper.agent.clone());
    let chosen = agent
        .as_ref()
        .and_then(|agent| agents.iter().position(|(kind, _)| kind == agent))
        .map_or(0, |at| at + 1);
    let labels: Vec<String> = std::iter::once(t!("The agent that starts them").to_owned())
        .chain(agents.iter().map(|(_, label)| label.clone()))
        .collect();
    let kinds: Vec<String> = agents.iter().map(|(kind, _)| kind.clone()).collect();
    let agent_choice = Choice::new(
        labels,
        chosen,
        move |bench, at, cx| {
            let helper = at
                .checked_sub(1)
                .and_then(|at| kinds.get(at))
                .map(|agent| Helper {
                    agent: agent.clone(),
                    provider: None,
                    model: None,
                });
            save_helper(bench, helper, cx);
        },
        window,
        cx,
    );
    let paid = agent.map(|agent| {
        let routes: Vec<(String, String)> = fields(bench, cx)
            .map(|fields| {
                fields
                    .providers
                    .iter()
                    .filter(|provider| provider.connected)
                    .filter(|provider| provider.agents.contains(&agent))
                    .map(|provider| (provider.id.clone(), provider.label.clone()))
                    .collect()
            })
            .unwrap_or_default();
        let current = helper
            .as_ref()
            .and_then(|helper| helper.provider.as_deref());
        let chosen = current
            .and_then(|current| routes.iter().position(|(id, _)| id == current))
            .map_or(0, |at| at + 1);
        let labels: Vec<String> =
            std::iter::once(t!("{agent} account", agent = bench.agent_name(&agent)))
                .chain(routes.iter().map(|(_, label)| label.clone()))
                .collect();
        let ids: Vec<String> = routes.iter().map(|(id, _)| id.clone()).collect();
        Choice::new(
            labels,
            chosen,
            move |bench, at, cx| {
                let Some(mut helper) = fields(bench, cx).and_then(|fields| fields.helper.clone())
                else {
                    return;
                };
                helper.provider = at.checked_sub(1).and_then(|at| ids.get(at)).cloned();
                save_helper(bench, Some(helper), cx);
            },
            window,
            cx,
        )
    });
    let model = helper
        .as_ref()
        .and_then(|helper| helper.model.clone())
        .unwrap_or_default();
    let route = fields(bench, cx).and_then(|fields| {
        let helper = helper.as_ref()?;
        let route = fields
            .providers
            .iter()
            .find(|each| Some(&each.id) == helper.provider.as_ref())?;
        route.choices.defaults.get(&helper.agent).cloned()
    });
    let placeholder = route.unwrap_or_else(|| t!("Its default").into());
    change_fields(bench, cx, |fields, cx| {
        fields.helper_model.update(cx, |input, cx| {
            input.set_placeholder(placeholder, window, cx);
            input.set_value(model, window, cx);
        });
        fields.helper_choices = Some((helper, agent_choice, paid));
    });
}

fn helpers(fields: &Fields, connected: bool, cx: &App) -> AnyElement {
    let Some((_, agent, paid)) = &fields.helper_choices else {
        return div().into_any_element();
    };
    let paid_about = (!connected).then_some(t!("Add models to pay another way."));
    div()
        .child(rows::row(
            t!("Helpers run on"),
            Some(t!("The small agents a chat starts for side jobs.")),
            agent.view(),
            cx,
        ))
        .children(
            paid.as_ref()
                .map(|paid| rows::row(t!("Paid by"), paid_about, paid.view(), cx)),
        )
        .when(fields.helper.is_some(), |body| {
            body.child(rows::row(
                t!("Model"),
                Some(t!("Leave empty for its default.")),
                div()
                    .w(px(220.))
                    .child(ui::Field::new(&fields.helper_model)),
                cx,
            ))
        })
        .into_any_element()
}

/// Opens the view that adds plans, keys and local models.
fn add_models_button(id: &'static str, this: &Entity<Workbench>) -> AnyElement {
    let this = this.clone();
    ui::Button::new(id, t!("Add models"), ui::Variant::Outline)
        .icon(crate::icons::Icon::Plus)
        .on_click(move |_, _, cx| {
            this.update(cx, |bench, cx| {
                crate::settings::open_sub(bench, Some(crate::settings::Sub::AddModels), cx)
            })
        })
        .into_any_element()
}

/// The person's own providers that are connected, then each org's keys.
pub fn render(
    bench: &Workbench,
    fields: &Fields,
    lit: &dyn Fn(&str) -> bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> Vec<AnyElement> {
    let mut connected: Vec<&ModelProvider> = (fields.providers.iter())
        .filter(|provider| provider.org.is_none() && provider.connected)
        .collect();
    sikemux_base::sort::by_key(&mut connected, |provider| provider.kind == Kind::Local);
    let orgs: Vec<AnyElement> = (fields.orgs.iter())
        .filter_map(|vault| org_group(bench, fields, vault, lit("Org keys"), this, cx))
        .collect();
    let body: AnyElement = match connected.is_empty() {
        true => rows::note(
            t!("Agents run on their own sign-ins until you add a key, a plan or a local model."),
            cx,
        ),
        false => div()
            .children(
                (connected.iter()).map(|provider| connected_row(bench, fields, provider, this, cx)),
            )
            .into_any_element(),
    };
    let title = match orgs.is_empty() {
        true => n!("Connected"),
        false => n!("Yours"),
    };
    std::iter::once(rows::section_with(
        title,
        (!connected.is_empty()).then(|| connected.len().to_string().into()),
        Some(add_models_button("provider-add-models", this)),
        None,
        lit("Connected"),
        body,
        cx,
    ))
    .chain(orgs)
    .collect()
}

/// The header button of the add models view, which adds a provider of the person's own.
pub(in crate::settings::pages) fn add_models_action(this: &Entity<Workbench>) -> AnyElement {
    let this = this.clone();
    ui::Button::new(
        "provider-add-own",
        t!("Custom provider"),
        ui::Variant::Outline,
    )
    .icon(crate::icons::Icon::Plus)
    .on_click(move |_, window, cx| {
        this.update(cx, |bench, cx| {
            let here = core::Target::here(&bench.asks);
            bench.add_provider_to(here, None, window, cx)
        })
    })
    .into_any_element()
}

/// A filter over the add models view: every provider, or one kind, with how many it holds.
fn narrow_chip(
    kind: Option<Kind>,
    label: SharedString,
    count: usize,
    fields: &Fields,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let active = fields.narrowed == kind;
    let picking = this.clone();
    div()
        .id(SharedString::from(format!("add-models-kind-{label}")))
        .flex()
        .items_center()
        .gap(SPACE_1)
        .h(px(26.))
        .px(SPACE_2H)
        .rounded(crate::theme::radius_2())
        .text_size(crate::theme::ui_text(TEXT_XS))
        .font_weight(FontWeight::MEDIUM)
        .text_color(if active {
            t.text_primary
        } else {
            t.text_secondary
        })
        .when(active, |pill| pill.bg(t.surface_chosen))
        .when(!active, |pill| {
            pill.hover(|style| style.bg(t.surface_hover).text_color(t.text_primary))
        })
        .clicks(move |_, _, cx| {
            picking.update(cx, |bench, cx| {
                change_fields(bench, cx, |fields, _| fields.narrowed = kind);
            })
        })
        .child(label)
        .child(
            div()
                .text_size(crate::theme::ui_text(TEXT_2XS))
                .font_weight(FontWeight::NORMAL)
                .text_color(t.text_tertiary)
                .child(count.to_string()),
        )
        .into_any_element()
}

/// Every plan, keyed provider and local runner, to connect one.
pub fn add_models(
    bench: &Workbench,
    fields: &Fields,
    lit: &dyn Fn(&str) -> bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> Vec<AnyElement> {
    let t = Tokens::get(cx).clone();
    let query = fields.finding.read(cx).value().trim().to_lowercase();
    let of_kind = |kind: Kind| -> Vec<&ModelProvider> {
        let mut providers: Vec<&ModelProvider> = (fields.providers.iter())
            .filter(|provider| provider.kind == kind && provider.org.is_none())
            .filter(|provider| query.is_empty() || provider.label.to_lowercase().contains(&query))
            .collect();
        sikemux_base::sort::by_key(&mut providers, |provider| !provider.custom);
        providers
    };
    let quiet = |provider: &ModelProvider| {
        row(
            Some(provider_mark(&provider.id, Some(ui::Tone::Ok), cx)),
            provider.label.clone(),
            None,
            div()
                .text_size(crate::theme::ui_text(TEXT_2XS_H))
                .text_color(t.text_tertiary)
                .child(t!("Connected")),
            cx,
        )
    };
    const KINDS: [(Kind, &str); 3] = [
        (Kind::Plan, n!("Coding plans")),
        (Kind::Api, n!("API keys")),
        (Kind::Local, n!("On this host")),
    ];
    let count = |kind: Option<Kind>| {
        (KINDS.iter())
            .filter(|(each, _)| kind.is_none_or(|kind| kind == *each))
            .map(|(each, _)| of_kind(*each).len())
            .sum::<usize>()
    };
    let chips = [(None, t!("All"))]
        .into_iter()
        .chain(KINDS.map(|(kind, title)| (Some(kind), crate::i18n::tr(title))))
        .map(|(kind, label)| narrow_chip(kind, label.into(), count(kind), fields, this, cx));
    let field = div()
        .px(SPACE_4)
        .pb(SPACE_2)
        .flex()
        .flex_col()
        .gap(SPACE_2H)
        .child(ui::Field::new(&fields.finding).icon(crate::icons::Icon::Search))
        .child(div().flex().flex_wrap().gap(SPACE_1).children(chips));
    let mut sections = vec![field.into_any_element()];
    for (kind, title) in KINDS {
        let providers = of_kind(kind);
        if providers.is_empty() || fields.narrowed.is_some_and(|narrowed| narrowed != kind) {
            continue;
        }
        let body =
            div().children(
                providers
                    .iter()
                    .map(|provider| match (kind, provider.connected) {
                        (Kind::Local, _) => local_row(bench, fields, provider, this, cx),
                        (_, true) => quiet(provider),
                        (_, false) => keyed_row(bench, fields, provider, this, cx),
                    }),
            );
        sections.push(rows::section(title, None, None, lit(title), body, cx));
    }
    if sections.len() == 1 {
        sections.push(rows::note(t!("No provider matches."), cx));
    }
    sections
}

/// The model agents start their helpers on.
pub fn helpers_section(fields: &Fields, lit: &dyn Fn(&str) -> bool, cx: &App) -> AnyElement {
    let connected = fields.providers.iter().any(|provider| provider.connected);
    rows::section(
        n!("Helper agents"),
        None,
        None,
        lit("Helper agents"),
        helpers(fields, connected, cx),
        cx,
    )
}
