//! What a chat offers to pick before its agent starts.

use crate::agent_accounts::sign_in;
use crate::server::chat_state::ChatParts;
use crate::server::workspace::{launcher_of, ModelPick, OfferRead};
use crate::server::workspace_state::WorkspaceParts;
use sikemux_view::workspace::{ConfigPicker, WorkspaceAgent};

use super::native::ReadsOptions;
use super::*;

/// The launcher id for `chat` on `launch`: the active account when set, else the launcher the
/// chat began on, else the provider itself.
pub fn launcher_for(chat: &Chat, launch: &ChatLaunch) -> String {
    match &launch.account {
        Some(account) => {
            crate::server::workspace::LauncherId::on(&launch.provider, &account.id).to_string()
        }
        None => chat
            .origin
            .launcher
            .clone()
            .unwrap_or_else(|| launch.provider.clone()),
    }
}

/// Attaches the catalog's effort levels when an agent's options have models but no effort row
/// (for example on a cold cache or degraded Antigravity session).
fn attach_catalog_efforts(provider: &str, options: &mut Value, picked: Option<&str>) {
    if pickers::options_offer_effort(options)
        || !pickers::options_offer_any(options, "model")
        || pickers::current_model_declares_efforts(options)
    {
        return;
    }
    let Some(agent) = crate::agent_catalog::agent(provider) else {
        return;
    };
    let Some(&first_effort) = agent.efforts.first() else {
        return;
    };
    let offered =
        agent.chat.as_ref().is_some_and(|chat| chat.offers_effort()) || provider == "antigravity";
    if !offered {
        return;
    }
    let Some(rows) = options.as_array_mut() else {
        return;
    };
    let id = if provider == "antigravity" {
        "thought_level"
    } else {
        "effort"
    };
    let current = picked
        .filter(|level| agent.efforts.contains(level))
        .unwrap_or(first_effort);
    let choices = agent
        .efforts
        .iter()
        .map(|level| pickers::choice(level, &pickers::level_name(level), None))
        .collect();
    let row = pickers::effort_select(
        id,
        "Effort",
        "Available effort levels for this model",
        current,
        choices,
    );
    let model_at = rows
        .iter()
        .position(|row| row["id"] == "model")
        .unwrap_or(0);
    rows.insert(model_at + 1, row);
}

/// Hydrates a degraded session's `configOptions` (e.g. mode-only options from an unauthenticated
/// ACP session) with cached launcher models and efforts while preserving existing rows like `mode`.
pub fn hydrate_degraded_options(core: &Core, chat: &Chat, raw_options: &Value) -> Option<Value> {
    if !pickers::options_need_hydration(raw_options) {
        return None;
    }
    let launch = chat.current_launch();
    let launcher = launcher_for(chat, &launch);
    let mut options = if raw_options.is_array() {
        raw_options.clone()
    } else {
        Value::Array(Vec::new())
    };
    if launch.model_provider.is_none() {
        if let Some(fallback) = core.workspaces().launcher_options(&launcher) {
            pickers::hydrate_missing_pickers(&mut options, &fallback);
        }
    }
    if let Some(model) = &launch.model {
        offer_model(core, &launch, &mut options, model);
        pickers::pick(&mut options, |row| row["id"] == "model", model);
    }
    if !pickers::options_offer_any(&options, "model") {
        return None;
    }
    pickers::fit_effort(&mut options);
    attach_catalog_efforts(&launch.provider, &mut options, launch.effort.as_deref());
    if let Some(effort) = &launch.effort {
        pickers::pick(&mut options, sikemux_fold::pickers::is_effort, effort);
    }
    Some(options)
}

/// Hydrates a sleeping/saved agent's `configOptions` from cached launcher options when the feed
/// has no selectable models.
pub fn sleeping_options(
    core: &Core,
    agent: &WorkspaceAgent,
    existing: Option<&Value>,
) -> Option<Value> {
    let mut options = existing
        .filter(|value| value.is_array())
        .cloned()
        .unwrap_or_else(|| Value::Array(Vec::new()));
    if agent.model_provider.is_none() && pickers::options_need_hydration(&options) {
        if let Some(fallback) = core.workspaces().launcher_options(&launcher_of(agent)) {
            pickers::hydrate_missing_pickers(&mut options, &fallback);
        }
    }
    if !pickers::options_offer_any(&options, "model") {
        return None;
    }
    if let Some(model) = &agent.model {
        pickers::pick(&mut options, |row| row["id"] == "model", model);
    }
    pickers::fit_effort(&mut options);
    attach_catalog_efforts(&agent.provider, &mut options, agent.effort.as_deref());
    if let Some(effort) = &agent.effort {
        pickers::pick(&mut options, sikemux_fold::pickers::is_effort, effort);
    }
    Some(options)
}

/// The options a chat that waits for the person offers: those its launcher's agent last
/// offered, on the model it will start with and that model's efforts, but not its speed,
/// which only a running session takes. The model it starts with is always among them, as one
/// a provider serves is not among its agent's own.
pub fn waiting_options(core: &Core, chat: &Chat) -> Option<Value> {
    let launch = chat.current_launch();
    let launcher = launcher_for(chat, &launch);
    let mut options = if launch.model_provider.is_some() {
        Value::Array(Vec::new())
    } else {
        core.workspaces()
            .launcher_options(&launcher)
            .filter(Value::is_array)
            .unwrap_or_else(|| Value::Array(Vec::new()))
    };
    let had_cached_models = pickers::options_offer_any(&options, "model");
    if let Some(model) = &launch.model {
        offer_model(core, &launch, &mut options, model);
    }
    if let Some(rows) = options.as_array_mut() {
        rows.retain(|row| row["category"] != sikemux_fold::pickers::SPEED);
    }
    if options.as_array().is_none_or(Vec::is_empty) {
        return None;
    }
    if let Some(model) = &launch.model {
        pickers::pick(&mut options, |row| row["id"] == "model", model);
    }
    pickers::fit_effort(&mut options);
    if !had_cached_models {
        attach_catalog_efforts(&launch.provider, &mut options, launch.effort.as_deref());
    }
    if let Some(effort) = &launch.effort {
        pickers::pick(&mut options, sikemux_fold::pickers::is_effort, effort);
    }
    Some(options)
}

/// Puts `model` among the models `options` offer, named as its provider's API names it.
pub fn offer_model(core: &Core, launch: &ChatLaunch, options: &mut Value, model: &str) {
    let Some(rows) = options.as_array_mut() else {
        return;
    };
    let name = launch
        .model_provider
        .as_deref()
        .and_then(|id| core.workspaces().providers()?.find(id))
        .map_or(model, |provider| {
            provider.api_model(&launch.provider, model)
        })
        .to_owned();
    let choice = serde_json::json!({ "value": model, "name": name });
    let Some(row) = rows.iter_mut().find(|row| row["id"] == "model") else {
        rows.push(serde_json::json!({
            "id": "model",
            "name": "Model",
            "category": "model",
            "type": "select",
            "currentValue": model,
            "options": [choice],
        }));
        return;
    };
    if !pickers::choices_offer(&row["options"], model) {
        match row["options"].as_array_mut() {
            Some(choices) => choices.insert(0, choice),
            None => row["options"] = Value::Array(vec![choice]),
        }
    }
}

/// Tells a chat whose session has not started what it offers to pick: what the launcher
/// offered last.
pub fn show_options(core: &Core, chat: &Chat) {
    if let Some(options) = waiting_options(core, chat) {
        tell_options(chat, options);
    }
}

/// What a session that just started says when it does not run the model or effort its chat
/// showed until then, `shown`. What it runs is kept in place of what was remembered.
pub fn settle_choices(core: &Core, chat: &Chat, shown: &Value, setup: &Value) -> Option<Value> {
    let mut launch = chat.current_launch();
    if launch.model_provider.is_some() {
        return None;
    }
    let (shown_model, shown_effort) = pickers::pickers(shown);
    let (model, effort) = pickers::pickers(&setup["configOptions"]);
    let model = swapped(shown_model, model);
    let effort = swapped(shown_effort, effort).filter(|_| launch.effort.is_some());
    let said = model.as_ref().or(effort.as_ref())?;
    let agent = crate::agent_catalog::agent(&launch.provider)
        .map_or(launch.provider.as_str(), |agent| agent.label);
    let why = match said.offered {
        true => format!("It started on it rather than {}.", said.shown),
        false => format!("{agent} does not offer {} here.", said.shown),
    };
    let said = notice(
        "warning",
        &format!("This chat runs {}", said.runs),
        Some(&why),
    );
    let kept = core.workspaces().model_pick(&launch.provider);
    let mut pick = ModelPick::default();
    if let Some(Swapped { from, to, .. }) = model {
        if kept.as_ref().and_then(|kept| kept.model.as_ref()) == Some(&from) {
            pick.model = Some(to.clone());
        }
        launch.model = Some(to);
    }
    if let Some(Swapped { from, to, .. }) = effort {
        if kept.and_then(|kept| kept.effort).as_ref() == Some(&from) {
            pick.effort = Some(to.clone());
        }
        launch.effort = Some(to);
    }
    let kept = core.workspaces().edit_agent(chat.agent_id(), |agent| {
        agent.model.clone_from(&launch.model);
        agent.effort.clone_from(&launch.effort);
    });
    let kept = kept.and_then(|_| core.workspaces().keep_model_pick(&launch.provider, pick));
    if let Err(error) = kept {
        eprintln!("sikemux core: the model a chat runs was not kept: {error}");
    }
    chat.set_current(launch);
    Some(said)
}

struct Swapped {
    from: String,
    to: String,
    shown: String,
    runs: String,
    offered: bool,
}

fn swapped(shown: Option<ConfigPicker>, runs: Option<ConfigPicker>) -> Option<Swapped> {
    let (shown, runs) = (shown?, runs?);
    let label = |picker: &ConfigPicker| {
        (picker.choices.iter())
            .find(|choice| choice.value == picker.current)
            .map_or(&picker.current, |choice| &choice.label)
            .clone()
    };
    let (was, is) = (label(&shown), label(&runs));
    let same = shown.current == runs.current || was == is;
    if same || shown.current.is_empty() || runs.current.is_empty() {
        return None;
    }
    Some(Swapped {
        offered: (runs.choices.iter()).any(|choice| choice.value == shown.current),
        from: shown.current,
        to: runs.current,
        shown: was,
        runs: is,
    })
}

/// Tells a chat that waits for the person what it offers to pick, while its agent's CLI is
/// asked again with no session, so the models of a CLI updated or signed in since then show
/// before a session starts.
pub fn offer_options(core: &Arc<Core>, chat: &Arc<Chat>) {
    show_options(core, chat);
    let launch = chat.current_launch();
    let launcher = launcher_for(chat, &launch);
    ask_offers(core, launcher, launch);
}

/// Asks a waiting chat's agent again what it offers, when the last ask failed or its program
/// or sign-in changed since, as the person opens its model picker. Also hydrates stopped or
/// degraded chats whose feed has no selectable models.
pub fn read_models(core: &Arc<Core>, agent_id: &str) {
    if let Some(chat) = core.chats().get(agent_id) {
        let launch = chat.current_launch();
        let launcher = launcher_for(&chat, &launch);
        if chat.unstarted() {
            let current = core
                .workspaces()
                .last_offer_read(&launcher)
                .is_some_and(|read| read.unread.is_none() && read.asked_of == asked_of(&launch));
            if !current {
                ask_offers(core, launcher, launch);
            }
            return;
        }
        let existing = chat.feed.config_options().unwrap_or(Value::Null);
        if pickers::options_need_hydration(&existing) {
            if let Some(hydrated) = hydrate_degraded_options(core, &chat, &existing) {
                tell_options(&chat, hydrated);
            }
            if !core.workspaces().keeps_options(&launcher) {
                ask_offers(core, launcher, launch);
            }
        }
        return;
    }
    let (Some(agent), Some(feed)) = (
        core.workspaces().agent(agent_id),
        core.chats().heard(agent_id),
    ) else {
        return;
    };
    let existing = feed.config_options();
    if existing
        .as_ref()
        .is_some_and(|options| !pickers::options_need_hydration(options))
    {
        return;
    }
    if let Some(hydrated) = sleeping_options(core, &agent, existing.as_ref()) {
        let session = agent.resume_id.unwrap_or_else(|| agent_id.to_owned());
        feed.emit(
            ChatEventKind::SessionUpdate,
            serde_json::json!({
                "sessionId": session,
                "update": {
                    "sessionUpdate": UpdateKind::ConfigOptionUpdate,
                    "configOptions": hydrated,
                },
            }),
        );
    }
}

/// Asks `launch`'s agent what it offers, for the chats of `launcher` that wait and those to
/// come. One asked once already in a session opened for it is not asked again.
pub fn ask_offers(core: &Arc<Core>, launcher: String, launch: ChatLaunch) {
    if launch.model_provider.is_some() {
        return;
    }
    let reads = native::reads_options(&launch.provider);
    let asks_in_session = reads == ReadsOptions::Unkept;
    let asks = match reads {
        ReadsOptions::Always => true,
        ReadsOptions::Unkept => !core.workspaces().keeps_options(&launcher),
        ReadsOptions::Never => false,
    };
    if !asks || !core.workspaces().start_offer_read(&launcher) {
        return;
    }
    let core = core.clone();
    sikemux_base::runtime::spawn_task(async move {
        if core.workspaces().forget_failed_read(&launcher) {
            tell_waiting(&core, &launcher);
        }
        let asked = asked_of(&launch);
        let read = match asks_in_session && signed_out(&launch) {
            true => Err("it is not signed in".to_owned()),
            false => native::read_options(&launch).await,
        };
        let unread = unread(&launch, read.as_ref().err());
        match &read {
            Ok(options) => {
                (core.workspaces()).note_config_options(&launcher, options, &ModelPick::default())
            }
            Err(error) => eprintln!("sikemux core: {launcher} offered nothing to pick: {error}"),
        }
        core.workspaces().offer_read(
            &launcher,
            OfferRead {
                asked_of: asked,
                unread,
            },
        );
        tell_waiting(&core, &launcher);
    });
}

/// Tells the chats of `launcher` that wait what they offer to pick.
fn tell_waiting(core: &Core, launcher: &str) {
    let waiting =
        core.chats().all().into_iter().filter(|chat| {
            chat.unstarted() && launcher_for(chat, &chat.current_launch()) == launcher
        });
    for chat in waiting {
        let options = waiting_options(core, &chat).unwrap_or(Value::Array(Vec::new()));
        tell_options(&chat, options);
    }
}

/// The environment `launch`'s agent runs in, its account's included.
fn account_env(launch: &ChatLaunch) -> std::collections::BTreeMap<String, String> {
    let mut env = launch.env.clone();
    if let Some(account) = &launch.account {
        env.extend(account.env.clone());
    }
    env
}

/// The program `launch` runs and the account it is signed in to, as they stand now.
fn asked_of(launch: &ChatLaunch) -> String {
    let program = sikemux_process::files::real_path(&launch.program)
        .unwrap_or_else(|_| launch.program.clone());
    let changed = std::fs::metadata(&program)
        .and_then(|file| file.modified())
        .ok();
    let signed_in = sign_in::signed_in(&launch.provider, &account_env(launch));
    format!("{} {changed:?} {signed_in:?}", program.display())
}

fn signed_out(launch: &ChatLaunch) -> bool {
    sign_in::signed_in(&launch.provider, &account_env(launch)) == Some(sign_in::SignIn::SignedOut)
}

/// Why `launch`'s agent cannot say what it offers, or cannot run what it says, as a failure:
/// signed out, or the ask's `error`.
fn unread(launch: &ChatLaunch, error: Option<&String>) -> Option<Value> {
    let kind = match (signed_out(launch), error) {
        (true, _) => "signIn",
        (false, Some(_)) => "other",
        (false, None) => return None,
    };
    Some(serde_json::json!({
        "kind": kind,
        "details": error,
        "account": launch.account.as_ref().map(|account| &account.id),
    }))
}

/// Tells `chat` what it offers to pick, and why its agent could not say, if it could not.
pub fn tell_options(chat: &Chat, options: Value) {
    let launcher = launcher_for(chat, &chat.current_launch());
    let unread =
        (chat.core.upgrade()).and_then(|core| core.workspaces().last_offer_read(&launcher)?.unread);
    tell_update(
        chat,
        serde_json::json!({
            "sessionUpdate": UpdateKind::ConfigOptionUpdate,
            "configOptions": options,
            "failure": unread,
        }),
    );
}

/// Says `update` in a chat whose agent may not have started yet.
pub fn tell_update(chat: &Chat, update: Value) {
    let session = chat
        .launch
        .resume_id
        .clone()
        .unwrap_or_else(|| chat.agent_id().to_owned());
    chat.emit(
        ChatEventKind::SessionUpdate,
        serde_json::json!({ "sessionId": session, "update": update }),
    );
}

/// Keeps a model or effort chosen before the chat's agent starts, which starts on it.
pub fn choose_before_start(
    core: &Core,
    chat: &Chat,
    config_id: &str,
    value: String,
) -> CoreResult<Value> {
    let options = waiting_options(core, chat).unwrap_or(Value::Null);
    let row = options.as_array().into_iter().flatten().find(|row| {
        row["id"] == config_id
            || (sikemux_fold::pickers::is_effort(row) && pickers::is_effort_id(config_id))
    });
    let mut launch = chat.current_launch();
    match row {
        Some(row) if row["id"] == "model" => launch.model = Some(value),
        Some(row) if sikemux_fold::pickers::is_effort(row) => launch.effort = Some(value),
        None if config_id == "model" && launch.model_provider.is_some() => {
            launch.model = Some(value)
        }
        _ => return Err(format!("{config_id} is chosen once the chat starts").into()),
    }
    chat.set_current(launch);
    let options = waiting_options(core, chat).unwrap_or(Value::Null);
    keep_model_choice(core, chat.agent_id(), &options);
    tell_options(chat, options.clone());
    Ok(serde_json::json!({ "configOptions": options }))
}

/// Picks the model or effort an asleep chat wakes on: kept with its agent, which it starts with
/// when it wakes, and shown in its pickers at once.
pub fn choose_while_asleep(
    core: &Core,
    agent_id: &str,
    config_id: &str,
    value: String,
) -> CoreResult<Value> {
    let Some(agent) = core.workspaces().agent(agent_id) else {
        return Err(NOT_RUNNING.into());
    };
    let feed = core.chats().heard(agent_id);
    let its_own = core.chats().rests_as(agent_id, &agent.provider);
    let own_options = feed
        .as_ref()
        .and_then(|feed| feed.config_options())
        .filter(|_| its_own);
    let mut options = match own_options {
        Some(options) if !pickers::options_need_hydration(&options) => options,
        other => sleeping_options(core, &agent, other.as_ref()).unwrap_or(Value::Null),
    };
    let is_model = {
        if let Some(row) = (options.as_array_mut().into_iter().flatten())
            .find(|row| {
                row["id"] == config_id
                    || (sikemux_fold::pickers::is_effort(row) && pickers::is_effort_id(config_id))
            })
            .filter(|row| row["id"] == "model" || sikemux_fold::pickers::is_effort(row))
        {
            let is_model = row["id"] == "model";
            if is_model
                && agent.model_provider.is_some()
                && !pickers::choices_offer(&row["options"], &value)
            {
                let name = agent
                    .model_provider
                    .as_deref()
                    .and_then(|id| core.workspaces().providers()?.find(id))
                    .map_or(value.as_str(), |provider| {
                        provider.api_model(&agent.provider, &value)
                    })
                    .to_owned();
                let choice = serde_json::json!({ "value": value, "name": name });
                match row["options"].as_array_mut() {
                    Some(choices) => choices.push(choice),
                    None => row["options"] = Value::Array(vec![choice]),
                }
            }
            row["currentValue"] = Value::String(value);
            is_model
        } else if config_id == "model" {
            let pick = ModelPick {
                model: Some(value),
                effort: None,
            };
            let kept = core
                .workspaces()
                .edit_agent(agent_id, |agent| {
                    agent.model = pick.model.clone();
                })
                .and_then(|_| core.workspaces().keep_model_pick(&agent.provider, pick));
            if let Err(error) = kept {
                eprintln!("sikemux core: the agent's model choice was not kept: {error}");
            }
            return Ok(serde_json::json!({ "configOptions": options }));
        } else {
            return Err(format!("{config_id} is chosen once the chat starts").into());
        }
    };
    if is_model {
        pickers::fit_effort(&mut options);
    }
    keep_model_choice(core, agent_id, &options);
    if let Some(feed) = feed {
        let session = agent.resume_id.unwrap_or_else(|| agent_id.to_owned());
        feed.emit(
            ChatEventKind::SessionUpdate,
            serde_json::json!({
                "sessionId": session,
                "update": { "sessionUpdate": UpdateKind::ConfigOptionUpdate, "configOptions": options },
            }),
        );
    }
    Ok(serde_json::json!({ "configOptions": options }))
}

/// Keeps the model and effort a chat now runs on with its agent, so its next
/// session starts on them, and with its kind of agent, so its new chats do too. An effort its
/// effort row does not offer is left out.
pub fn keep_model_choice(core: &Core, agent_id: &str, options: &Value) {
    let Some(agent) = core.workspaces().agent(agent_id) else {
        return;
    };
    let (model, effort) = crate::acp::pickers::pickers(options);
    let model = model
        .map(|model| model.current)
        .filter(|model| !model.is_empty());
    let effort = effort
        .filter(|effort| (effort.choices.iter()).any(|choice| choice.value == effort.current))
        .map(|effort| effort.current);
    if model.is_none() && effort.is_none() {
        return;
    }
    let pick = ModelPick { model, effort };
    let kept = core.workspaces().edit_agent(agent_id, |agent| {
        if pick.model.is_some() {
            agent.model = pick.model.clone();
        }
        if pick.effort.is_some() {
            agent.effort = pick.effort.clone();
        }
    });
    let kept = kept.and_then(|_| core.workspaces().keep_model_pick(&agent.provider, pick));
    if let Err(error) = kept {
        eprintln!("sikemux core: the agent's model choice was not kept: {error}");
    }
}

#[derive(serde::Deserialize)]
pub struct AgentModelsParams {
    pub agent: String,
}

/// The model choice `agent` last offered, from any launcher of it.
pub fn models_of(core: &Core, agent: &str) -> Option<ConfigPicker> {
    let options = core.workspaces().launcher_options(agent)?;
    pickers::pickers(&options).0
}
