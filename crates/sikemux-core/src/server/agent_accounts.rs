//! The core's calls about the person's agent accounts, which the app's
//! settings and rail make.

use crate::server::changed::ChangedCore;
use crate::server::changed::What;
use crate::server::chat_state::ChatParts;
use crate::server::parts::Parts;
use crate::server::serving::ServeParts;
use crate::server::workspace_state::WorkspaceParts;
pub use sikemux_calls::agent_accounts::Availability;
use sikemux_calls::agent_accounts::READING_STALE_AFTER_MS;
pub use sikemux_calls::agent_accounts::{
    Account, Authenticate, ChatAccounts, ChatAccountsParams, Choosing, Forget, InProject,
    MoveChatParams, MovedChat, NamedAccount, Picked, Removing, Smart, StayedChat, Unpicking,
};
pub use sikemux_calls::agent_accounts::{
    AccountUsage, Adding, Installed, KeptReset, Saving, UsedReset, UsingReset,
};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, Once};
use std::time::Duration;

use super::agent_sign_in;
use super::changed::Topic;
use super::connection::blocking;
use super::workspace::refresh_launchers;
use super::{Core, CoreResult};
use crate::acp::failure::FailureKind;
use crate::agent_accounts::allocate::{self, Candidate, Placement};
use crate::agent_accounts::{
    antigravity, by_hand, chat_account, defaults, folders, status, unpaid, usage, Book, Profile,
};
use crate::agent_catalog::{AgentEntry, AGENTS};
use crate::flights::{shared, Flights};
use crate::launch::discovery;
use sikemux_agents::custom_agents;
use sikemux_process::sync::Locked;
use sikemux_view::agent_accounts::Identity;
use sikemux_view::turn::AccountHold;
use sikemux_wire::protocol::ChatAccount;

/// The program the account's agent runs as, found afresh.
async fn program(core: &Core, account: &Account) -> CoreResult<PathBuf> {
    let spec = core
        .workspaces()
        .account_spec(&account.provider, account.config_path.as_deref());
    Ok(spec.program().await?)
}

/// Changes the person's accounts, offers agents on them afresh and tells
/// every client, answering with the accounts as they are now.
async fn change(
    core: &Arc<Core>,
    edit: impl FnOnce(&mut Book) -> Result<(), String>,
) -> CoreResult<Book> {
    let mut book = core.workspaces().accounts().unwrap_or_default();
    edit(&mut book)?;
    core.workspaces().set_accounts(book.clone())?;
    refresh_launchers(core.clone()).await;
    core.changed(What::Read(Topic::AgentAccounts));
    Ok(book.with_built_ins())
}

/// Moves `provider`'s chats onto the account `id` the person chose, where it
/// keeps their chats too, with a turn at work carrying on there. Agents in a
/// terminal stay where they are.
async fn move_chats(
    core: &Arc<Core>,
    provider: &str,
    id: &str,
) -> (Vec<MovedChat>, Vec<StayedChat>) {
    let (mut moved, mut stayed) = (Vec::new(), Vec::new());
    for agent_id in core.workspaces().agent_ids() {
        let Some(agent) = core.workspaces().agent(&agent_id) else {
            continue;
        };
        let on = agent.profile_id.clone().unwrap_or_default();
        if agent.provider != provider || agent.terminal || on == id {
            continue;
        }
        let takers = match super::chat::accounts(core, &agent_id) {
            Ok(takers) => takers,
            Err(error) => {
                stayed.push(StayedChat {
                    agent_id,
                    why: error.to_string(),
                });
                continue;
            }
        };
        let Some(account) = takers.others.into_iter().find(|other| other.id == id) else {
            let why = takers
                .none_because
                .unwrap_or_else(|| "That account keeps its chats apart from this one".into());
            stayed.push(StayedChat { agent_id, why });
            continue;
        };
        match super::chat::move_chat(core, &agent_id, account).await {
            Ok(()) => moved.push(MovedChat { agent_id, from: on }),
            Err(error) => stayed.push(StayedChat {
                agent_id,
                why: error.to_string(),
            }),
        }
    }
    (moved, stayed)
}

/// One pick of an agent's account at a time, so that quick picks record each default and move
/// the chats in the order they ran.
fn pick_turn(provider: &str) -> Arc<tokio::sync::Mutex<()>> {
    static TURNS: LazyLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> =
        LazyLock::new(Mutex::default);
    TURNS
        .locked()
        .entry(provider.to_owned())
        .or_default()
        .clone()
}

pub(super) async fn set(core: &Arc<Core>, book: Book) -> CoreResult<()> {
    core.workspaces().set_accounts(book)?;
    refresh_launchers(core.clone()).await;
    Ok(())
}

static CUSTOM_AGENTS_APPLIED: AtomicU64 = AtomicU64::new(0);
const CUSTOM_AGENTS_SETTLE: Duration = Duration::from_millis(150);

/// Tells every client that the agents it can pick from moved, and has the launchers follow.
async fn custom_agents_moved(core: &Arc<Core>) {
    refresh_launchers(core.clone()).await;
    core.changed(What::Read(Topic::Catalog));
    core.changed(What::Read(Topic::AgentAccounts));
    core.changed(What::Read(Topic::AgentStatus));
    core.changed(What::View);
}

async fn apply_custom_agents_change(core: &Arc<Core>) {
    let generation = blocking(|| Ok(custom_agents::refresh()))
        .await
        .unwrap_or_else(|_| custom_agents::generation());
    let previous = CUSTOM_AGENTS_APPLIED.swap(generation, Ordering::AcqRel);
    if generation != previous {
        custom_agents_moved(core).await;
    }
}

/// Watches `custom-agents.json` on disk so edits outside the Settings UI refresh launchers
/// and every connected client.
pub(super) async fn follow_custom_agents(core: Arc<Core>) {
    let Some(path) = custom_agents::file_path() else {
        return;
    };
    let Some(folder) = path.parent().map(Path::to_path_buf) else {
        return;
    };
    let _ = blocking(|| {
        let _ = custom_agents::entries();
        Ok(())
    })
    .await;
    CUSTOM_AGENTS_APPLIED.store(custom_agents::generation(), Ordering::Release);
    loop {
        let watch_dir = if folder.is_dir() {
            folder.clone()
        } else {
            let Some(ancestor) = folder.ancestors().find(|dir| dir.is_dir()) else {
                return;
            };
            ancestor.to_path_buf()
        };
        let watching_target = watch_dir == folder;
        let (sender, mut changes) = tokio::sync::mpsc::unbounded_channel();
        let Ok(_watcher) =
            core.watch_hub()
                .watch(&watch_dir, notify::RecursiveMode::NonRecursive, move |_| {
                    let _ = sender.send(());
                })
        else {
            return;
        };
        apply_custom_agents_change(&core).await;
        if !watching_target && folder.is_dir() {
            continue;
        }
        let mut switch_to_target = false;
        while changes.recv().await.is_some() {
            tokio::time::sleep(CUSTOM_AGENTS_SETTLE).await;
            while changes.try_recv().is_ok() {}
            apply_custom_agents_change(&core).await;
            if !watching_target && folder.is_dir() {
                switch_to_target = true;
                break;
            }
        }
        if !switch_to_target {
            return;
        }
    }
}

/// Adds an ACP agent of the person's own to `custom-agents.json`, whether or not its program
/// is there yet; the agents page lists it either way, so a mistyped command can be removed.
pub(super) async fn add_custom(
    core: &Arc<Core>,
    config: custom_agents::CustomAgentConfig,
) -> CoreResult<custom_agents::CustomAgentConfig> {
    let added = blocking(move || custom_agents::add(config).map_err(Into::into)).await?;
    CUSTOM_AGENTS_APPLIED.store(custom_agents::generation(), Ordering::Release);
    custom_agents_moved(core).await;
    Ok(added)
}

/// Takes a custom agent out of `custom-agents.json`; whether it was listed is the answer.
pub(super) async fn remove_custom(
    core: &Arc<Core>,
    params: sikemux_calls::custom_agents::RemoveParams,
) -> CoreResult<bool> {
    let kind = params.kind;
    let removed = blocking(move || custom_agents::remove(&kind).map_err(Into::into)).await?;
    if removed {
        CUSTOM_AGENTS_APPLIED.store(custom_agents::generation(), Ordering::Release);
        custom_agents_moved(core).await;
    }
    Ok(removed)
}

pub(super) async fn save(core: &Arc<Core>, saving: Saving) -> CoreResult<Book> {
    change(core, |book| {
        book.save(saving.profile);
        Ok(())
    })
    .await
}

/// Takes the account off the list. One signed in by hand goes with the folder that holds its
/// sign-in, so no chat may be running on it.
pub(super) async fn remove(core: &Arc<Core>, removing: Removing) -> CoreResult<Book> {
    let book = core.workspaces().accounts().unwrap_or_default();
    let folder = (book.profile(&removing.id))
        .filter(|profile| by_hand(&profile.provider))
        .and_then(|profile| profile.config_path.clone());
    let (Some(folder), Some(profile)) = (folder, book.profile(&removing.id).cloned()) else {
        let gone = book.profile(&removing.id).cloned();
        let book = change(core, |book| book.remove(&removing.id)).await?;
        forget_person(&book, gone.as_ref());
        return Ok(book);
    };
    let in_use = || {
        (core.chats().all().iter()).any(|chat| {
            chat.current_launch()
                .account
                .is_some_and(|on| on.id == removing.id)
        })
    };
    const IN_USE: &str = "Close the chats on this account, or move them to another, then remove it";
    if in_use() {
        return Err(IN_USE.into());
    }
    let gone = profile.clone();
    let account = agent_sign_in::Account {
        agent: sikemux_view::agent_catalog::AgentKind::Antigravity,
        executable_path: None,
        config_path: Some(folder.clone()),
    };
    let before = book;
    let book = change(core, |book| book.remove(&removing.id)).await?;
    agent_sign_in::stop(account).await;
    // A chat that was starting on it as it went.
    if in_use() {
        change(core, |book| {
            book.save(profile);
            for (agent, id) in before.selected {
                if id == removing.id {
                    book.selected.entry(agent).or_insert(id);
                }
            }
            for (project, ids) in before.projects {
                if ids.contains(&removing.id) {
                    book.projects
                        .entry(project)
                        .or_default()
                        .push(removing.id.clone());
                }
            }
            Ok(())
        })
        .await?;
        return Err(IN_USE.into());
    }
    let removed = sikemux_base::runtime::spawn_blocking(move || antigravity::remove(&folder)).await;
    removed.map_err(|error| error.to_string())??;
    forget_person(&book, Some(&gone));
    Ok(book)
}

/// Lets go of who a removed account was, unless another in `book` is the same sign-in.
fn forget_person(book: &Book, gone: Option<&Profile>) {
    let Some(gone) = gone else {
        return;
    };
    let shared = (book.profiles.iter())
        .any(|kept| kept.provider == gone.provider && kept.config_path == gone.config_path);
    if !shared {
        crate::agent_accounts::last_known::forget(&gone.provider, gone.config_path.as_deref());
    }
}

pub(super) async fn select(core: &Arc<Core>, choosing: Choosing) -> CoreResult<Book> {
    Ok(pick(core, choosing).await?.book)
}

/// Makes the account the one the agent's chats start on while smart is off, and moves the open
/// chats there too.
pub(super) async fn pick(core: &Arc<Core>, choosing: Choosing) -> CoreResult<Picked> {
    let turn = pick_turn(&choosing.provider);
    let _turn = turn.lock().await;
    let before = core.workspaces().accounts().unwrap_or_default();
    let back_to = before.chosen(&choosing.provider);
    let (provider, id) = (choosing.provider.clone(), choosing.id.clone());
    let book = change(core, move |book| {
        book.selected.insert(provider, id);
        Ok(())
    })
    .await?;
    let (moved, stayed) = match book.smart || by_hand(&choosing.provider) {
        true => (Vec::new(), Vec::new()),
        false => move_chats(core, &choosing.provider, &choosing.id).await,
    };
    Ok(Picked {
        book,
        undo: Unpicking {
            provider: choosing.provider,
            picked: choosing.id,
            back_to,
            moved,
        },
        stayed,
    })
}

/// Puts each chat a pick moved back on the account it was on, unless it has since gone to a third
/// account. A chat still on its way to the pick is sent back too, as its move is queued.
pub(super) async fn unpick(core: &Arc<Core>, undoing: Unpicking) -> CoreResult<Book> {
    let turn = pick_turn(&undoing.provider);
    let _turn = turn.lock().await;
    let (provider, back_to) = (undoing.provider.clone(), undoing.back_to.clone());
    let book = change(core, move |book| {
        let known = (book.clone().with_built_ins().profile(&back_to))
            .is_some_and(|profile| profile.provider == provider);
        if !known {
            return Err(format!("{back_to} is not an account of {provider}"));
        }
        book.selected.insert(provider, back_to);
        Ok(())
    })
    .await?;
    for moved in &undoing.moved {
        let Some(agent) = core.workspaces().agent(&moved.agent_id) else {
            continue;
        };
        let on = agent.profile_id.as_deref();
        if agent.provider != undoing.provider
            || on.is_some_and(|on| on != undoing.picked && on != moved.from)
        {
            continue;
        }
        let Some(target) = book
            .profile(&moved.from)
            .filter(|profile| profile.provider == undoing.provider)
        else {
            continue;
        };
        let account = chat_account(target);
        if let Err(error) = super::chat::move_chat(core, &moved.agent_id, account).await {
            eprintln!(
                "sikemux core: {} stayed on its account: {error}",
                moved.agent_id
            );
        }
    }
    Ok(book)
}

pub(super) async fn set_smart(core: &Arc<Core>, smart: Smart) -> CoreResult<Book> {
    change(core, move |book| {
        book.smart = smart.on;
        Ok(())
    })
    .await
}

/// Lets new chats in a project start on an account, or keeps them off it. A project then lists
/// the accounts it uses, and goes back to taking any once it lists them all.
pub(super) async fn set_in_project(core: &Arc<Core>, setting: InProject) -> CoreResult<Book> {
    change(core, move |book| {
        let every = book.clone().with_built_ins().profiles;
        let provider = (every.iter())
            .find(|profile| profile.id == setting.account_id)
            .map(|profile| profile.provider.clone())
            .ok_or("that account is not one Sikemux keeps")?;
        let ids = (book.projects.entry(setting.project.clone()))
            .or_insert_with(|| every.iter().map(|profile| profile.id.clone()).collect());
        ids.retain(|id| id != &setting.account_id);
        if setting.allowed {
            ids.push(setting.account_id.clone());
        }
        let keeps_one = (every.iter())
            .filter(|profile| profile.provider == provider)
            .any(|profile| ids.contains(&profile.id));
        if !keeps_one {
            return Err("A project keeps at least one account of each agent".into());
        }
        if every.iter().all(|profile| ids.contains(&profile.id)) {
            book.projects.remove(&setting.project);
        }
        Ok(())
    })
    .await
}

/// The person's accounts with `provider`'s agent that could take a new chat now: signed in,
/// each with its last reading. Empty while smart is off, or when only the already-chosen account
/// is available (so a single healthy account costs nothing). Still returns a single healthy
/// sibling when the chosen account is currently unavailable.
fn subscription_reading(provider: &str, config_path: Option<&str>) -> Option<usage::Reading> {
    if crate::agent_accounts::is_api_key_account(provider, config_path, None) {
        return None;
    }
    usage::last_reading(provider, config_path)
}

fn candidates(book: &Book, provider: &str) -> Vec<(Profile, Option<usage::Reading>)> {
    if !book.smart_for(provider) {
        return Vec::new();
    }
    let signed_in = signed_in(book, provider);
    let chosen = book.chosen(provider);
    match signed_in.as_slice() {
        [] => return Vec::new(),
        [only] if only.id == chosen => return Vec::new(),
        _ => {}
    }
    (signed_in.into_iter())
        .map(|profile| {
            let reading = subscription_reading(provider, profile.config_path.as_deref());
            (profile, reading)
        })
        .collect()
}

/// The person's accounts with `provider`'s agent that are signed in and paid for.
fn signed_in(book: &Book, provider: &str) -> Vec<Profile> {
    (book.clone().with_built_ins().profiles.into_iter())
        .filter(|profile| profile.provider == provider)
        .filter(|profile| {
            let config_path = profile.config_path.as_deref();
            crate::agent_accounts::profile_signed_in(provider, profile)
                && !unpaid::is_unpaid(provider, config_path)
                && !subscription_reading(provider, config_path)
                    .is_some_and(|reading| reading.usage.is_subscription_inactive())
                && !crate::agent_accounts::is_unpaid_free_plan(provider, config_path, None)
        })
        .collect()
}

fn is_stale_past_reset(reading: &usage::Reading, now: u64) -> bool {
    now.saturating_sub(reading.read_at) >= READING_STALE_AFTER_MS
        && reading.usage.all_deciding_past_reset(now)
}

/// Whether `id`'s last reading is at 100% for `model`.
pub(crate) fn is_full(book: &Book, provider: &str, id: &str, model: Option<&str>) -> bool {
    let book = book.clone().with_built_ins();
    let Some(profile) = book
        .profile(id)
        .filter(|profile| profile.provider == provider)
    else {
        return false;
    };
    let Some(reading) = subscription_reading(provider, profile.config_path.as_deref()) else {
        return false;
    };
    let placing = allocate::Chat {
        model,
        person: true,
    };
    allocate::full(&reading.usage, placing, sikemux_process::clock::epoch_ms())
}

/// An account of `provider` that still has quota for `chat`, preferring the one with the best
/// room, else any signed-in account whose reading is not at 100%.
pub(crate) fn with_quota(book: &Book, provider: &str, chat: &Placing) -> Option<Placement> {
    let allowed = |profile: &Profile| {
        (chat.cwd.as_deref()).is_none_or(|cwd| book.allowed_in(cwd, &profile.id))
    };
    let readings: Vec<(Profile, Option<usage::Reading>)> = (signed_in(book, provider).into_iter())
        .filter(allowed)
        .map(|profile| {
            let reading = subscription_reading(provider, profile.config_path.as_deref());
            (profile, reading)
        })
        .collect();
    let now = sikemux_process::clock::epoch_ms();
    let placing = allocate::Chat {
        model: chat.model.as_deref(),
        person: true,
    };
    let offered = offered(provider, &readings, now);
    allocate::place(&offered, placing, now).or_else(|| {
        let usable = |reading: &Option<usage::Reading>| {
            !reading.as_ref().is_some_and(|reading| {
                reading.usage.is_subscription_inactive()
                    || reading.usage.is_unpaid_free_plan()
                    || allocate::full(&reading.usage, placing, now)
            })
        };
        let used = |reading: &Option<usage::Reading>| {
            reading
                .as_ref()
                .and_then(|reading| reading.usage.nearest_used(placing.model, now))
                .unwrap_or(0.0)
        };
        let open = readings
            .iter()
            .filter(|(_, reading)| {
                usable(reading)
                    && !reading
                        .as_ref()
                        .is_some_and(|reading| is_stale_past_reset(reading, now))
            })
            .min_by(|(_, a), (_, b)| used(a).total_cmp(&used(b)))
            .or_else(|| {
                readings
                    .iter()
                    .filter(|(_, reading)| usable(reading))
                    .min_by(|(_, a), (_, b)| used(a).total_cmp(&used(b)))
            })?;
        Some(Placement {
            id: open.0.id.clone(),
            why: "It still has quota left".into(),
        })
    })
}

/// Another chat agent the person is signed in to with room for a chat in `cwd`, for a chat
/// whose own agent has no usage left on any account it may use. An account not read yet counts
/// as having room.
pub(crate) fn other_agent_with_room(
    book: &Book,
    provider: &str,
    cwd: &Path,
) -> Option<&'static str> {
    let now = sikemux_process::clock::epoch_ms();
    let has_room = |agent: &AgentEntry| {
        let readings: Vec<(Profile, Option<usage::Reading>)> = (signed_in(book, agent.kind)
            .into_iter())
        .filter(|profile| book.allowed_in(cwd, &profile.id))
        .filter(|profile| {
            book.smart_for(agent.kind)
                || !by_hand(agent.kind)
                || profile.id == book.chosen(agent.kind)
        })
        .map(|profile| {
            let reading = subscription_reading(agent.kind, profile.config_path.as_deref());
            (profile, reading)
        })
        .collect();
        let offered = offered(agent.kind, &readings, now);
        offered.iter().any(|candidate| candidate.usage.is_none())
            || allocate::place(&offered, allocate::Chat::default(), now).is_some()
    };
    AGENTS
        .iter()
        .filter(|agent| agent.kind != provider && agent.usage && agent.chat.is_some())
        .find(|agent| has_room(agent))
        .map(|agent| agent.kind)
}

/// The account a chat goes to while smart is on, and why: the one [`allocate::place`] picks.
/// None while smart is off, the agent has one account here, or no reading leaves any room.
pub(crate) fn placement(
    book: &Book,
    provider: &str,
    chat: &Placing,
    among: impl Fn(&Profile) -> bool,
) -> Option<Placement> {
    let allowed = |profile: &Profile| {
        (chat.cwd.as_deref()).is_none_or(|cwd| book.allowed_in(cwd, &profile.id))
    };
    let candidates: Vec<_> = (candidates(book, provider).into_iter())
        .filter(|(profile, _)| among(profile) && allowed(profile))
        .collect();
    let now = sikemux_process::clock::epoch_ms();
    let offered = offered(provider, &candidates, now);
    let placing = allocate::Chat {
        model: chat.model.as_deref(),
        person: chat.person,
    };
    let placed = allocate::place(&offered, placing, now);
    let chosen = book.chosen(provider);
    let chosen_allowed = (book.clone().with_built_ins().profile(&chosen)).is_some_and(allowed);
    let chosen_available = candidates.iter().any(|(profile, _)| profile.id == chosen);
    placed.or_else(|| {
        let first = candidates
            .first()
            .filter(|_| !chosen_allowed || !chosen_available)?;
        let why = if !chosen_allowed {
            "It is an account this project uses"
        } else {
            "The chosen account is currently unavailable"
        };
        Some(Placement {
            id: first.0.id.clone(),
            why: why.into(),
        })
    })
}

fn offered<'a>(
    provider: &str,
    candidates: &'a [(Profile, Option<usage::Reading>)],
    now: u64,
) -> Vec<Candidate<'a>> {
    (candidates.iter())
        .map(|(profile, reading)| Candidate {
            id: &profile.id,
            usage: reading
                .as_ref()
                .filter(|reading| {
                    !reading.usage.is_subscription_inactive()
                        && !reading.usage.is_unpaid_free_plan()
                        && !is_stale_past_reset(reading, now)
                })
                .map(|reading| &reading.usage),
            burn: usage::burn(provider, profile.config_path.as_deref()),
        })
        .collect()
}

/// What is known of the chat being placed.
#[derive(Default)]
pub(crate) struct Placing {
    pub model: Option<String>,
    /// It answers a message the person sent, so it may use the tenth agents leave them.
    pub person: bool,
    /// Where it works, for the accounts its project uses.
    pub cwd: Option<PathBuf>,
}

/// How long a chat waits to start for its accounts' readings to come in, before it is placed
/// on what is already known.
const FRESH_READINGS_WITHIN: std::time::Duration = std::time::Duration::from_secs(3);

/// Reads again the plan of each of `provider`'s accounts whose reading is older than a
/// lookup is kept, waiting a moment for them; a slow lookup carries on behind.
pub(crate) async fn freshen(core: Arc<Core>, book: Book, provider: String) {
    let provider = provider.as_str();
    let now = sikemux_process::clock::epoch_ms();
    let old = |reading: &Option<usage::Reading>| {
        reading.as_ref().is_none_or(|reading| {
            now.saturating_sub(reading.read_at) > usage::USAGE_TTL.as_millis() as u64
        })
    };
    let lookups: Vec<_> = (candidates(&book, provider).into_iter())
        .filter(|(_, reading)| old(reading))
        .map(|(profile, _)| {
            let (core, provider) = (core.clone(), provider.to_owned());
            sikemux_base::runtime::spawn_task(async move {
                let account = Account {
                    provider: provider.clone(),
                    config_path: profile.config_path.clone(),
                };
                if let Ok(program) = program(&core, &account).await {
                    let config_path = profile.config_path.as_deref();
                    let _ = usage::usage(&provider, &program, config_path).await;
                    core.changed(What::Read(Topic::Usage));
                }
            })
        })
        .collect();
    if lookups.is_empty() {
        return;
    }
    let _ = tokio::time::timeout(
        FRESH_READINGS_WITHIN,
        futures_util::future::join_all(lookups),
    )
    .await;
}

pub(super) async fn add(adding: Adding) -> CoreResult<String> {
    blocking(move || Ok(folders::add(&adding.provider, "account")?)).await
}

/// Asks an account again, once however many ask together, and tells every
/// client when the answer changed.
async fn recheck(
    core: Arc<Core>,
    provider: String,
    config_path: Option<String>,
    program: PathBuf,
) -> status::Checked {
    static CHECKING: LazyLock<Flights<String, status::Checked>> = LazyLock::new(Flights::default);
    let generation = status::generation();
    let flight = format!(
        "{generation}\0{provider}\0{}",
        config_path.as_deref().unwrap_or("")
    );
    shared(&CHECKING, flight, async {
        let keys = {
            let (core, provider) = (core.clone(), provider.clone());
            blocking(move || Ok(core.workspaces().provider_keys(&provider)))
                .await
                .unwrap_or_default()
        };
        let config_path = config_path.as_deref();
        let checked = status::ask(&provider, &program, config_path, keys).await;
        if status::keep(&provider, config_path, &checked, generation) {
            core.workspaces()
                .note_status(&provider, config_path, &checked.status);
            if matches!(checked.status, status::AgentStatus::Ready { .. })
                && !crate::agent_catalog::agent(&provider).is_some_and(|agent| agent.usage)
            {
                core.hosts().machines.note_auth_verified(
                    super::hosts::machine::LOCAL_KEY,
                    &provider,
                    sikemux_process::clock::epoch_ms(),
                );
            }
            core.changed(What::View);
            core.changed(What::Read(Topic::AgentStatus));
            if checked.account.is_some() {
                core.changed(What::Read(Topic::Usage));
            }
        }
        checked
    })
    .await
}

#[cfg(not(test))]
const SETUP_STATUS_WAIT: Duration = Duration::from_secs(4);
#[cfg(test)]
const SETUP_STATUS_WAIT: Duration = Duration::from_secs(10);

async fn wait_or_background(
    task: impl std::future::Future<Output = status::Checked> + Send + 'static,
    wait: Duration,
) -> status::Checked {
    let (done_tx, done_rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let checked = task.await;
        let _ = done_tx.send(checked);
    });
    match tokio::time::timeout(wait, done_rx).await {
        Ok(Ok(checked)) => checked,
        _ => status::Checked {
            status: status::AgentStatus::Unknown,
            account: None,
        },
    }
}

/// What is known of an account, at once whenever anything is: an answer that
/// no longer holds is given while the account is asked again behind it.
async fn checked(
    core: &Arc<Core>,
    provider: &str,
    config_path: Option<&str>,
    program: &Path,
) -> status::Checked {
    checked_within(core, provider, config_path, program, None).await
}

async fn checked_within(
    core: &Arc<Core>,
    provider: &str,
    config_path: Option<&str>,
    program: &Path,
    wait: Option<Duration>,
) -> status::Checked {
    let ask = || {
        recheck(
            core.clone(),
            provider.to_owned(),
            config_path.map(str::to_owned),
            program.to_owned(),
        )
    };
    match status::known(provider, config_path) {
        Some((checked, true)) => checked,
        Some((checked, false)) => {
            tokio::spawn(ask());
            checked
        }
        None => match wait {
            Some(budget) => wait_or_background(ask(), budget).await,
            None => ask().await,
        },
    }
}

/// Offers agents afresh and tells every client each time a program whose
/// check timed out answers in the background.
fn follow_late_answers(core: &Arc<Core>) {
    static FOLLOWING: Once = Once::new();
    FOLLOWING.call_once(|| {
        let core = core.clone();
        tokio::spawn(async move {
            loop {
                discovery::answered_late().notified().await;
                refresh_launchers(core.clone()).await;
                core.changed(What::Read(Topic::AgentStatus));
            }
        });
    });
}

/// Asks each agent without an answer, or last heard signed out, whether it is signed in.
pub(super) async fn check_launchers(core: &Arc<Core>) {
    let checks = core
        .workspaces()
        .chat_launchers()
        .into_iter()
        .filter_map(|launcher| {
            let program = launcher.program?;
            let known = status::known(
                &launcher.agent.provider,
                launcher.agent.config_path.as_deref(),
            );
            let needs_account = crate::agent_catalog::agent(&launcher.agent.provider)
                .is_some_and(|agent| agent.accounts)
                && known
                    .as_ref()
                    .is_none_or(|(checked, _)| checked.account.is_none());
            if !needs_account
                && known
                    .as_ref()
                    .is_some_and(|(checked, _)| !checked.status.is_signed_out())
            {
                return None;
            }
            let core = core.clone();
            Some(async move {
                recheck(
                    core,
                    launcher.agent.provider,
                    launcher.agent.config_path,
                    program,
                )
                .await;
            })
        });
    futures_util::future::join_all(checks).await;
}

/// Probes locally auth-expired CLIs to auto-recover once the person signs back in.
pub(super) async fn recheck_auth_expired(core: &Arc<Core>) {
    let expired = core.hosts().machines.local_auth_expired_clis();
    if expired.is_empty() {
        return;
    }
    for provider in expired {
        let launchers: Vec<_> = core
            .workspaces()
            .chat_launchers()
            .into_iter()
            .filter(|launcher| launcher.agent.provider.eq_ignore_ascii_case(&provider))
            .collect();
        let checks_usage = crate::agent_catalog::agent(&provider).is_some_and(|agent| agent.usage);
        for launcher in launchers {
            let Some(program) = launcher.program else {
                continue;
            };
            let config_path = launcher.agent.config_path.as_deref();
            if checks_usage {
                usage::forget_lookup(&launcher.agent.provider, config_path);
                let lookup = usage::usage(&launcher.agent.provider, &program, config_path).await;
                note_sign_in(core, &launcher.agent.provider, config_path, &lookup);
                if lookup.as_ref().is_ok_and(|usage| {
                    !usage.is_subscription_inactive() && !usage.is_unpaid_free_plan()
                }) && !unpaid::is_unpaid(&launcher.agent.provider, config_path)
                {
                    super::hosts::machine::broadcast_harness_state(
                        core,
                        &launcher.agent.provider,
                        false,
                        true,
                        false,
                        None,
                    );
                    break;
                }
            } else {
                let checked = recheck(
                    core.clone(),
                    launcher.agent.provider.clone(),
                    launcher.agent.config_path.clone(),
                    program,
                )
                .await;
                if matches!(checked.status, status::AgentStatus::Ready { .. }) {
                    core.hosts().machines.note_auth_verified(
                        super::hosts::machine::LOCAL_KEY,
                        &launcher.agent.provider,
                        sikemux_process::clock::epoch_ms(),
                    );
                    super::hosts::machine::broadcast_harness_state(
                        core,
                        &launcher.agent.provider,
                        false,
                        true,
                        false,
                        None,
                    );
                    break;
                }
            }
        }
    }
}

pub(super) async fn availability(core: &Arc<Core>, account: Account) -> CoreResult<Availability> {
    availability_within(core, account, None).await
}

async fn availability_within(
    core: &Arc<Core>,
    account: Account,
    status_wait: Option<Duration>,
) -> CoreResult<Availability> {
    follow_late_answers(core);
    let (provider, config_path) = (&account.provider, account.config_path.as_deref());
    let spec = core.workspaces().account_spec(provider, config_path);
    let (program, failures) = status::locate(&spec).await;
    let mut status = match &program {
        Some(program) => {
            checked_within(core, provider, config_path, program, status_wait)
                .await
                .status
        }
        None => status::unfound(&failures),
    };
    if matches!(status, status::AgentStatus::Ready { .. })
        && core.hosts().machines.is_local_auth_expired(provider)
    {
        status = status::AgentStatus::signed_out();
    }
    Ok(Availability {
        program,
        failures,
        status,
    })
}

pub(super) async fn status(core: &Arc<Core>, account: Account) -> CoreResult<status::AgentStatus> {
    Ok(availability(core, account).await?.status)
}

pub(super) async fn account_status(
    core: &Arc<Core>,
    account: Account,
) -> CoreResult<status::AccountStatus> {
    if !crate::agent_catalog::agent(&account.provider).is_some_and(|agent| agent.accounts) {
        return Err(crate::agent_accounts::NO_ACCOUNTS.into());
    }
    let program = program(core, &account).await?;
    let (provider, config_path) = (&account.provider, account.config_path.as_deref());
    let mut known = checked(core, provider, config_path, &program).await;
    if known.account.is_none() {
        // Its agent may still think it is signed in, so it is not asked again here.
        if known.status.is_signed_out() {
            let whose = crate::agent_accounts::last_known::signed_out(provider, config_path);
            return Ok(whose);
        }
        known = recheck(core.clone(), provider.clone(), account.config_path, program).await;
    }
    Ok(known
        .account
        .ok_or("The agent did not say who is signed in")??)
}

pub(super) async fn usage(core: &Arc<Core>, account: Account) -> CoreResult<usage::Usage> {
    let program = program(core, &account).await?;
    let config_path = account.config_path.as_deref();
    Ok(usage::usage(&account.provider, &program, config_path).await?)
}

/// Spends one of the account's limit resets and reads its limits again, telling clients.
pub(super) async fn use_reset(core: &Arc<Core>, using: UsingReset) -> CoreResult<UsedReset> {
    let Some(found) = (core.workspaces().usage_accounts().into_iter())
        .find(|account| account.launcher == using.launcher)
    else {
        return Err("That account is no longer offered".into());
    };
    let account = Account {
        provider: found.provider,
        config_path: found.config_path,
    };
    let program = program(core, &account).await?;
    let config_path = account.config_path.as_deref();
    let spend = crate::agent_catalog::AgentKind::from_name(&account.provider)
        .and_then(|agent| {
            agent
                .ops()
                .use_reset(&program, config_path, using.kind.as_deref())
        })
        .ok_or("This agent offers no limit resets")?;
    let outcome = spend.await?;
    usage::forget_lookup(&account.provider, config_path);
    let left = usage::usage(&account.provider, &program, config_path)
        .await
        .ok()
        .and_then(|read| read.resets)
        .map(|resets| resets.left);
    core.changed(What::Read(Topic::Usage));
    Ok(UsedReset { outcome, left })
}

/// Spends a reset for a chat that reached its limit, when [`allocate::reset_to_spend`] says one
/// should go, after reading the account it ran on afresh. Answers the account refilled, for the
/// chat to carry on there.
pub(crate) async fn refill_at_limit(
    core: &Arc<Core>,
    provider: &str,
    launch: &sikemux_wire::protocol::ChatLaunch,
) -> Option<String> {
    let book = core.workspaces().accounts().unwrap_or_default();
    let usable = |id: &str| {
        book.allowed_in(&launch.cwd, id)
            && (launch.account.iter().chain(&launch.fallbacks)).any(|account| account.id == id)
    };
    let readings = || -> Vec<(Profile, Option<usage::Reading>)> {
        (signed_in(&book, provider).into_iter())
            .filter(|profile| usable(&profile.id))
            .map(|profile| {
                let reading = usage::last_reading(provider, profile.config_path.as_deref());
                (profile, reading)
            })
            .collect()
    };
    let holds_resets = |readings: &[(Profile, Option<usage::Reading>)]| {
        (readings.iter()).any(|(_, reading)| {
            reading
                .as_ref()
                .is_some_and(|reading| reading.usage.resets.is_some())
        })
    };
    if !holds_resets(&readings()) {
        return None;
    }
    let config_path = crate::launch::named_account(provider, &launch.env).map(str::to_owned);
    let ran_on = Account {
        provider: provider.to_owned(),
        config_path: config_path.clone(),
    };
    let program = program(core, &ran_on).await.ok()?;
    usage::forget_lookup(provider, config_path.as_deref());
    usage::usage(provider, &program, config_path.as_deref())
        .await
        .ok()?;
    let readings = readings();
    let now = sikemux_process::clock::epoch_ms();
    let offered = offered(provider, &readings, now);
    let spend = allocate::reset_to_spend(&offered, launch.model.as_deref(), now)?;
    let launcher = super::workspace::LauncherId::on(provider, &spend.account).to_string();
    let using = UsingReset {
        launcher,
        kind: spend.kind,
    };
    match use_reset(core, using).await {
        Ok(used) if used.outcome == usage::ResetOutcome::Reset => Some(spend.account),
        Ok(_) => None,
        Err(error) => {
            eprintln!("sikemux core: a reset at the limit was not spent: {error}");
            None
        }
    }
}

pub(super) fn forget(core: &Arc<Core>, forget: Forget) {
    let (provider, config_path) = (forget.provider.as_deref(), forget.config_path.as_deref());
    status::forget(provider, config_path);
    if let Some(provider) = provider {
        usage::forget(provider, config_path);
        unpaid::clear(provider, config_path);
        core.hosts().machines.note_auth_verified(
            super::hosts::machine::LOCAL_KEY,
            provider,
            sikemux_process::clock::epoch_ms(),
        );
    } else {
        core.hosts()
            .machines
            .clear_host_auth_expired(super::hosts::machine::LOCAL_KEY);
    }
    sikemux_process::user_environment::reread();
    crate::launch::wsl::forget();
    discovery::forget_failures();
    tokio::spawn(refresh_launchers(core.clone()));
}

pub(super) fn mark_signed_out(core: &Core, account: Account) {
    signed_out(core, &account.provider, account.config_path.as_deref());
}

/// What the provider holds the account for, read off what it said as it refused a turn.
pub(super) fn hold_said(said: &str) -> AccountHold {
    let said = said.to_lowercase();
    let says = |signs: &[&str]| signs.iter().any(|sign| said.contains(sign));
    if says(&[
        "validation_required",
        "verify your account",
        "confirm this account is yours",
    ]) {
        AccountHold::Verification
    } else if says(&[
        "subscription_required",
        "do not have a valid license",
        "(#3501)",
    ]) {
        AccountHold::License
    } else {
        AccountHold::Unpaid
    }
}

fn payment_refusal_reason(failure: &crate::acp::failure::Failure) -> (&'static str, u64) {
    let details = failure.details.as_deref().unwrap_or_default();
    let hold = match failure.verify_at {
        Some(_) => AccountHold::Verification,
        None => hold_said(&format!("{}\n{details}", failure.title)),
    };
    match hold {
        AccountHold::Verification => (
            usage::ACCOUNT_NEEDS_VERIFICATION,
            unpaid::VERIFICATION_HOLD_MS,
        ),
        AccountHold::License => (usage::LICENSE_REQUIRED, unpaid::HOLD_MS),
        AccountHold::Unpaid | AccountHold::Unknown => {
            (usage::SUBSCRIPTION_PAST_DUE, unpaid::HOLD_MS)
        }
    }
}

/// How a turn of a chat on `account`, one of the person's profiles or the default one when
/// absent, ended: answered, which shows the account is usable, or refused for its sign-in,
/// verification, license, or unpaid plan.
pub(crate) fn turn_ended(
    core: &Arc<Core>,
    provider: &str,
    account: Option<&str>,
    refused: Option<&crate::acp::failure::Failure>,
) {
    let kind = refused.map(|failure| failure.kind);
    let stopped = match kind {
        Some(FailureKind::SignIn | FailureKind::Payment) => true,
        Some(FailureKind::Limit) => by_hand(provider),
        _ => false,
    };
    super::account_calls::turn_ended(core, stopped);
    if refused.is_none() {
        core.hosts().machines.note_auth_verified(
            super::hosts::machine::LOCAL_KEY,
            provider,
            sikemux_process::clock::epoch_ms(),
        );
    }
    if refused.is_none() && !unpaid::any() {
        return;
    }
    let book = core.workspaces().accounts().unwrap_or_default();
    let config_path = account
        .and_then(|id| book.profile(id))
        .and_then(|profile| profile.config_path.clone());
    let config_path = config_path.as_deref();
    match refused {
        None if unpaid::clear(provider, config_path) => {
            usage::forget(provider, config_path);
            core.changed(What::View);
            core.changed(What::Read(Topic::Usage));
        }
        Some(failure) if failure.kind == FailureKind::SignIn => {
            signed_out(core, provider, config_path);
        }
        Some(failure) if failure.kind == FailureKind::Payment => {
            let (reason, hold_ms) = payment_refusal_reason(failure);
            unpaid::mark_for(provider, config_path, reason, hold_ms);
            usage::forget_lookup(provider, config_path);
            core.changed(What::View);
            core.changed(What::Read(Topic::Usage));
        }
        _ => {}
    }
}

fn signed_out(core: &Core, provider: &str, config_path: Option<&str>) {
    let signed_out = status::AgentStatus::signed_out();
    core.workspaces()
        .note_status(provider, config_path, &signed_out);
    status::remember(provider, config_path, signed_out);
    super::hosts::machine::mark_local_auth_expired(core, provider, config_path);
    core.changed(What::View);
}

pub(super) fn retry_failed(core: &Core, failed: ChatAccountsParams) -> CoreResult<()> {
    core.chats().running(&failed.agent_id)?.retry_failed()
}

pub(super) fn discard_failed(core: &Core, failed: ChatAccountsParams) -> CoreResult<()> {
    core.chats().running(&failed.agent_id)?.discard_failed()
}

pub(super) fn chat_accounts(core: &Core, chat: ChatAccountsParams) -> CoreResult<ChatAccounts> {
    let named = |account: ChatAccount| NamedAccount {
        id: account.id,
        label: account.label,
    };
    let takers = super::chat::accounts(core, &chat.agent_id)?;
    Ok(ChatAccounts {
        account: takers.current.map(named),
        others: takers.others.into_iter().map(named).collect(),
        none_because: takers.none_because,
        smart: smart_pick(core, &chat.agent_id),
    })
}

/// The account the core would place the chat's next message from the person on now.
fn smart_pick(core: &Core, agent_id: &str) -> Option<String> {
    let agent = core.workspaces().agent(agent_id)?;
    let book = core.workspaces().accounts().unwrap_or_default();
    if !book.smart_for(&agent.provider) || agent.model_provider.is_some() {
        return None;
    }
    let chat = Placing {
        model: super::launching::model_of(core, &book, &agent.provider, agent.model.clone()),
        person: true,
        cwd: Some(agent.cwd.clone()),
    };
    placement(&book, &agent.provider, &chat, |_| true).map(|placed| placed.id)
}

pub(crate) struct Stranded {
    pub account: NamedAccount,
    pub why: sikemux_view::chat::FailureKind,
    pub chats: Vec<String>,
    pub to: Vec<NamedAccount>,
}

pub(crate) fn stranded(core: &Core) -> Vec<Stranded> {
    use sikemux_view::chat::FailureKind as Why;
    let named = |account: ChatAccount| NamedAccount {
        id: account.id,
        label: account.label,
    };
    let mut stranded: Vec<Stranded> = Vec::new();
    for (agent_id, turn) in super::turn_state::all(core) {
        let Some(why) = turn.failed.map(|failed| failed.why) else {
            continue;
        };
        let limited = why == Why::Limit
            && (core.workspaces().agent(&agent_id)).is_some_and(|agent| by_hand(&agent.provider));
        if !limited && !matches!(why, Why::Payment | Why::SignIn) {
            continue;
        }
        let Ok(takers) = super::chat::accounts(core, &agent_id) else {
            continue;
        };
        let Some(account) = takers.current.map(named) else {
            continue;
        };
        if limited && takers.others.is_empty() {
            continue;
        }
        match stranded
            .iter_mut()
            .find(|held| held.account.id == account.id && held.why == why)
        {
            Some(held) => held.chats.push(agent_id),
            None => stranded.push(Stranded {
                account,
                why,
                chats: vec![agent_id],
                to: takers.others.into_iter().map(named).collect(),
            }),
        }
    }
    stranded
}

/// How old a reading may grow before it says so: three of the app's reads missed.
/// Keeps the plan limits a chat's agent reported on the account `account_id` as that account's
/// reading, telling clients when it changed.
pub(crate) fn note_live(
    core: &Core,
    provider: &str,
    account_id: Option<&str>,
    live: Vec<usage::UsageWindow>,
) {
    let book = core
        .workspaces()
        .accounts()
        .unwrap_or_default()
        .with_built_ins();
    let profile = account_id.and_then(|id| book.profile(id));
    let config_path = profile.and_then(|profile| profile.config_path.as_deref());
    if usage::note_live(provider, config_path, live) {
        core.changed(What::Read(Topic::Usage));
    }
    core.hosts().machines.note_auth_verified(
        super::hosts::machine::LOCAL_KEY,
        provider,
        sikemux_process::clock::epoch_ms(),
    );
}

/// Every offered account's usage as last read, starting no agent's CLI.
pub(super) async fn usages(core: &Arc<Core>) -> Vec<AccountUsage> {
    usages_read(core, false).await
}

/// Reads every offered account's usage again from its CLI, as the person asked, and tells
/// clients. Each lookup asks the agent's service with the person's sign-in.
pub(super) async fn read_usages(core: &Arc<Core>) -> Vec<AccountUsage> {
    let found = usages_read(core, true).await;
    static FIRST: std::sync::Once = std::sync::Once::new();
    FIRST.call_once(|| {
        let read = found.iter().filter(|account| account.problem.is_none()).count();
        eprintln!(
            "sikemux core: read plan limits for {} accounts, {read} answered (first read since start)",
            found.len()
        );
    });
    core.changed(What::Read(Topic::Usage));
    found
}

async fn usages_read(core: &Arc<Core>, ask: bool) -> Vec<AccountUsage> {
    let mut found = Vec::new();
    for account in core.workspaces().usage_accounts() {
        let config_path = account.config_path.as_deref();
        let problem = match ask {
            false => usage::last_problem(&account.provider, config_path),
            true => {
                let asked = Account {
                    provider: account.provider.clone(),
                    config_path: account.config_path.clone(),
                };
                let lookup = match program(core, &asked).await {
                    Ok(program) => usage::usage(&account.provider, &program, config_path).await,
                    Err(error) => Err(error.to_string()),
                };
                note_sign_in(core, &account.provider, config_path, &lookup);
                lookup.err()
            }
        };
        let reading = usage::last_reading(&account.provider, config_path);
        let unpaid_reason = unpaid::reason(&account.provider, config_path);
        let (read_at, usage, problem) =
            resolved_account_usage(&account.provider, reading, problem, unpaid_reason);
        let has_accounts =
            crate::agent_catalog::agent(&account.provider).is_some_and(|agent| agent.accounts);
        if !include_account_usage(has_accounts, usage.is_some()) {
            continue;
        }
        let who = signed_in_as(&account.provider, &account.label, config_path);
        found.push(AccountUsage {
            launcher: account.launcher,
            provider: account.provider,
            label: account.label,
            email: who.email,
            name: who.name,
            signed_in: account.signed_in,
            read_at,
            usage,
            problem,
            next: false,
            kept: Vec::new(),
        });
    }
    mark_next(core, &mut found);
    found
}

/// Single-account agents without an accounts roster stay hidden until they have a reading,
/// but never disappear once a reading exists — ephemeral refresh errors must not flap them out.
fn include_account_usage(has_accounts: bool, has_usage: bool) -> bool {
    has_accounts || has_usage
}

/// Who the agent says the account is, asked of its own files when its sign-in was not checked yet.
fn signed_in_as(provider: &str, agent: &str, config_path: Option<&str>) -> Identity {
    if let Some((checked, _)) = status::known(provider, config_path) {
        if checked.status.is_signed_out() {
            return Identity::new(agent.to_owned(), None);
        }
        if let Some(Ok(status)) = checked.account {
            return Identity::new(agent.to_owned(), Some(&status));
        }
    }
    let (name, email) = status::person(provider, config_path);
    let mut status = status::AccountStatus {
        signed_in: true,
        name,
        email,
        ..Default::default()
    };
    crate::agent_accounts::last_known::fill(provider, config_path, &mut status);
    Identity::new(agent.to_owned(), Some(&status))
}

/// Prevents a cached paid-plan reading (such as a stale Ultra snapshot) from leaking through
/// once an account has been flagged unpaid or past due.
fn resolved_account_usage(
    provider: &str,
    reading: Option<usage::Reading>,
    problem: Option<String>,
    unpaid_reason: Option<String>,
) -> (Option<u64>, Option<usage::Usage>, Option<String>) {
    if let Some(reason) = unpaid_reason {
        if let Some(reading) = reading.filter(|reading| reading.usage.is_subscription_inactive()) {
            return (Some(reading.read_at), Some(reading.usage), None);
        }
        return (
            None,
            Some(usage::Usage {
                provider: provider.to_owned(),
                plan: None,
                tier: None,
                windows: Vec::new(),
                unavailable_reason: Some(reason),
                resets: None,
                light: false,
            }),
            None,
        );
    }
    (
        reading.as_ref().map(|reading| reading.read_at),
        reading.map(|reading| reading.usage),
        problem,
    )
}

/// Tells the launchers what a plan lookup showed of the account's sign-in, which nothing else
/// asks for an agent the person added no accounts to.
fn note_sign_in(
    core: &Arc<Core>,
    provider: &str,
    config_path: Option<&str>,
    lookup: &Result<usage::Usage, String>,
) {
    let cached = status::cached(provider, config_path);
    let was_out = cached
        .as_ref()
        .is_some_and(status::AgentStatus::is_signed_out);
    match lookup {
        Err(error) if error == usage::SIGNED_OUT => {
            if !was_out {
                signed_out(core, provider, config_path);
            } else {
                super::hosts::machine::mark_local_auth_expired(core, provider, config_path);
            }
        }
        Ok(usage)
            if !usage.is_subscription_inactive()
                && !usage.is_unpaid_free_plan()
                && !unpaid::is_unpaid(provider, config_path) =>
        {
            core.hosts().machines.note_auth_verified(
                super::hosts::machine::LOCAL_KEY,
                provider,
                sikemux_process::clock::epoch_ms(),
            );
            if was_out {
                status::forget(Some(provider), config_path);
                tokio::spawn(refresh_launchers(core.clone()));
            } else if matches!(cached, None | Some(status::AgentStatus::Unknown)) {
                let ready = status::AgentStatus::Ready {
                    account: Some("subscription".into()),
                };
                core.workspaces().note_status(provider, config_path, &ready);
                status::remember(provider, config_path, ready);
                core.changed(What::View);
            }
        }
        _ => {}
    }
}

/// Marks the account each agent's next new chat goes to, and the resets kept while chats on
/// the limit they refill wait for it to refill by itself.
fn mark_next(core: &Core, found: &mut [AccountUsage]) {
    let book = core.workspaces().accounts().unwrap_or_default();
    let providers: std::collections::BTreeSet<String> = found
        .iter()
        .map(|account| account.provider.clone())
        .collect();
    let now = sikemux_process::clock::epoch_ms();
    for provider in providers {
        let next = placement(&book, &provider, &Placing::default(), |_| true);
        let readings: Vec<_> = (signed_in(&book, &provider).into_iter())
            .map(|profile| {
                let reading = usage::last_reading(&provider, profile.config_path.as_deref());
                (profile, reading)
            })
            .collect();
        let offered = offered(&provider, &readings, now);
        for account in found
            .iter_mut()
            .filter(|account| account.provider == provider)
        {
            let id = super::workspace::LauncherId::parse(&account.launcher).account;
            account.next = next
                .as_ref()
                .is_some_and(|next| Some(next.id.as_str()) == id);
            account.kept = kept_resets(account, &offered, now);
        }
    }
}

/// The account's resets kept while chats under the limit each refills wait, with when the
/// first account under that limit refills.
fn kept_resets(account: &AccountUsage, offered: &[Candidate], now: u64) -> Vec<KeptReset> {
    let Some(usage) = account.usage.as_ref() else {
        return Vec::new();
    };
    let kinds = usage.resets.iter().flat_map(|resets| &resets.kinds);
    kinds
        .filter_map(|kind| {
            let window = (usage.windows.iter())
                .find(|window| Some(&window.label) == kind.window.as_ref())?;
            let kept = allocate::kept(offered, window.scope.as_deref(), now)?;
            Some(KeptReset {
                window: window.label.clone(),
                refills: kept.refills,
            })
        })
        .collect()
}

/// Environment the host's core needs on the agent's own login so sign-in and probes agree.
fn login_env(kind: &str) -> BTreeMap<String, String> {
    match kind {
        "antigravity" => antigravity::file_store(None)
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .collect(),
        _ => BTreeMap::new(),
    }
}

/// The agents found on this host, each on the account chosen for it. An agent that
/// keeps accounts is listed even when it is not found, so its account can be set up.
pub(super) async fn installed(core: &Arc<Core>) -> CoreResult<Vec<Installed>> {
    let book = core
        .workspaces()
        .accounts()
        .unwrap_or_default()
        .with_built_ins();
    let listed = blocking(move || {
        let entries: Vec<_> = crate::agent_catalog::all()
            .into_iter()
            .filter_map(|def| {
                let profile = book.in_use(def.kind).cloned();
                let explicit = profile
                    .as_ref()
                    .and_then(|profile| profile.executable_path.as_deref());
                (def.accounts
                    || custom_agents::is_custom(def.kind)
                    || !discovery::candidates(def, explicit).is_empty())
                .then_some((def, profile))
            })
            .collect();
        Ok(entries)
    })
    .await?;
    futures_util::future::try_join_all(listed.into_iter().map(|(def, profile)| async move {
        let config_path = profile
            .as_ref()
            .and_then(|profile| profile.config_path.clone());
        let explicit = profile
            .as_ref()
            .and_then(|profile| profile.executable_path.clone());
        let account = Account {
            provider: def.kind.to_owned(),
            config_path: config_path.clone(),
        };
        let Availability {
            program,
            failures,
            status,
        } = availability_within(core, account, Some(SETUP_STATUS_WAIT)).await?;
        let warning = program.as_ref().and_then(|path| {
            (!failures.is_empty())
                .then(|| format!("Skipped {}; using {}", failures.join("; "), path.display()))
        });
        let error = program.is_none().then(|| match failures.is_empty() {
            true => format!("{} executable was not found", def.label),
            false => failures.join("; "),
        });
        Ok(Installed {
            kind: def.kind.to_owned(),
            label: def.label.to_owned(),
            command: program
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned())
                .or(explicit)
                .unwrap_or_else(|| def.command.to_owned()),
            available: program.is_some(),
            error,
            warning,
            profile_id: profile.map(|profile| profile.id),
            default_model: defaults::configured_default_model(def.kind, config_path.as_deref()),
            default_effort: defaults::configured_default_effort(def.kind, config_path.as_deref()),
            config_path,
            status,
            version: None,
            running: Vec::new(),
            latest: None,
            updating: None,
            unlocks: Vec::new(),
            login_env: login_env(def.kind),
        })
    }))
    .await
}

/// Every agent the person can set up here: those found, and those Sikemux can install
/// that it did not find.
pub(super) async fn setup(core: &Arc<Core>) -> CoreResult<Vec<Installed>> {
    let mut agents = setup_list(installed(core).await?);
    super::agent_updates::add_versions(core, &mut agents);
    if let Some(ready) =
        (agents.iter()).find(|agent| matches!(agent.status, status::AgentStatus::Ready { .. }))
    {
        let agent = ready.kind.clone();
        super::usage::reach(core, super::usage::Step::AgentReady { agent });
    }
    Ok(agents)
}

/// `found` with the installable agents it lacks, ready ones first, then the featured,
/// each in the catalog's order.
fn setup_list(mut agents: Vec<Installed>) -> Vec<Installed> {
    let catalog = crate::agent_catalog::all();
    let missing: Vec<&AgentEntry> = catalog
        .iter()
        .copied()
        .filter(|def| {
            def.install_command().is_some() && !agents.iter().any(|agent| agent.kind == def.kind)
        })
        .collect();
    agents.extend(missing.into_iter().map(|def| Installed {
        kind: def.kind.to_owned(),
        label: def.label.to_owned(),
        command: def.command.to_owned(),
        available: false,
        error: None,
        warning: None,
        profile_id: None,
        config_path: None,
        default_model: None,
        default_effort: None,
        status: status::AgentStatus::Missing,
        version: None,
        running: Vec::new(),
        latest: None,
        updating: None,
        unlocks: Vec::new(),
        login_env: login_env(def.kind),
    }));
    agents.sort_by_key(|agent| {
        let ready = agent.available && !agent.status.is_signed_out();
        let at = catalog.iter().position(|def| def.kind == agent.kind);
        let featured = at
            .and_then(|at| catalog.get(at))
            .is_some_and(|def| def.featured);
        let free = at
            .and_then(|at| catalog.get(at))
            .is_some_and(|def| def.free_models);
        (!ready, !featured, !free, at)
    });
    agents
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(kind: &'static str, status: status::AgentStatus, available: bool) -> Installed {
        Installed {
            kind: kind.to_owned(),
            label: kind.to_owned(),
            command: kind.to_owned(),
            available,
            error: None,
            warning: None,
            profile_id: None,
            config_path: None,
            default_model: None,
            default_effort: None,
            status,
            version: None,
            running: Vec::new(),
            latest: None,
            updating: None,
            unlocks: Vec::new(),
            login_env: BTreeMap::new(),
        }
    }

    #[test]
    fn setup_adds_every_agent_it_can_install_but_did_not_find() {
        let ready = status::AgentStatus::Ready { account: None };
        let all = setup_list(vec![agent("claude", ready.clone(), true)]);
        let installable = AGENTS.iter().filter(|def| def.install_command().is_some());
        for def in installable {
            let listed = all
                .iter()
                .filter(|agent| agent.kind == def.kind)
                .collect::<Vec<_>>();
            assert_eq!(listed.len(), 1, "{}", def.kind);
            if def.kind == "claude" {
                assert_eq!(listed[0].status, ready);
            } else {
                assert!(!listed[0].available, "{}", def.kind);
                assert_eq!(listed[0].status, status::AgentStatus::Missing);
            }
        }
    }

    #[test]
    fn setup_puts_ready_agents_first_then_claude_and_codex_then_the_rest() {
        use status::AgentStatus::{Missing, Ready};
        let ordered = setup_list(vec![
            agent("grok", Missing, false),
            agent("codex", status::AgentStatus::signed_out(), true),
            agent(
                "opencode",
                Ready {
                    account: Some("apiKey".into()),
                },
                true,
            ),
            agent("hermes", Missing, false),
            agent("claude", Missing, false),
        ]);
        let given = ["grok", "codex", "opencode", "hermes", "claude"];
        let kinds: Vec<&str> = ordered
            .iter()
            .map(|agent| agent.kind.as_str())
            .filter(|kind| given.contains(kind))
            .collect();
        assert_eq!(kinds, ["opencode", "claude", "codex", "hermes", "grok"]);
    }

    #[test]
    fn setup_surfaces_free_model_agent_right_after_featured_when_none_are_ready() {
        let ordered = setup_list(Vec::new());
        let kinds: Vec<&str> = ordered
            .iter()
            .take(3)
            .map(|agent| agent.kind.as_str())
            .collect();
        assert_eq!(kinds, ["claude", "codex", "opencode"]);
    }

    #[tokio::test]
    async fn slow_status_probe_returns_unknown_within_budget_while_finishing_in_background() {
        let (finished_tx, finished_rx) = tokio::sync::oneshot::channel();
        let started = std::time::Instant::now();
        let checked = wait_or_background(
            async move {
                tokio::time::sleep(Duration::from_millis(120)).await;
                let _ = finished_tx.send(());
                status::Checked {
                    status: status::AgentStatus::Ready { account: None },
                    account: None,
                }
            },
            Duration::from_millis(25),
        )
        .await;
        assert_eq!(checked.status, status::AgentStatus::Unknown);
        assert!(started.elapsed() < Duration::from_millis(100));
        tokio::time::timeout(Duration::from_secs(1), finished_rx)
            .await
            .expect("background status probe should still complete")
            .unwrap();
    }

    #[test]
    fn antigravity_spawn_placement_uses_model_pool_even_while_builtin_status_unknown() {
        let dir = tempfile::tempdir().expect("temp dir");
        let acct_2_dir = dir.path().join("acct-2");
        let acct_2_tokens = acct_2_dir.join("antigravity-cli");
        std::fs::create_dir_all(&acct_2_tokens).expect("acct-2 dir");
        std::fs::write(acct_2_dir.join(".sikemux-account"), "").expect("acct-2 marker");
        std::fs::write(acct_2_tokens.join("antigravity-oauth-token"), "tok").expect("acct-2 token");
        let acct_2_path = acct_2_dir.to_string_lossy().into_owned();

        let book = Book {
            profiles: vec![Profile {
                id: "acct-2".into(),
                name: "Account 2".into(),
                provider: "antigravity".into(),
                accent: "#4285f4".into(),
                executable_path: None,
                config_path: Some(acct_2_path.clone()),
                environment_keys: Vec::new(),
            }],
            selected: BTreeMap::from([("antigravity".into(), "acct-2".into())]),
            smart: true,
            projects: BTreeMap::new(),
        };

        // Policy invariant (Rule #141): existing Antigravity chats still never auto-switch.
        assert!(by_hand("antigravity"));
        assert!(!book.auto_switches("antigravity"));

        // Built-in acct-1 has Unknown cached status (slow/pending probe) but cached usage
        // showing Claude and GPT 89% 5h / 94% 7d left. Added acct-2 has Gemini 89% 5h / 84% 7d
        // left, but Claude and GPT 0% / 0% exhausted.
        let now_secs = sikemux_process::clock::epoch_ms() / 1000;
        let reset_5h = Some(usage::UsageResetAt::Unix(now_secs + 3 * 3600));
        let reset_7d_soon = Some(usage::UsageResetAt::Unix(now_secs + 2 * 86_400));
        let reset_7d_later = Some(usage::UsageResetAt::Unix(now_secs + 5 * 86_400));

        status::remember("antigravity", None, status::AgentStatus::Unknown);
        usage::forget("antigravity", None);
        usage::forget("antigravity", Some(&acct_2_path));

        usage::note_live(
            "antigravity",
            None,
            vec![
                usage::UsageWindow {
                    label: "7d".into(),
                    scope: None,
                    used_percent: 25.0,
                    resets_at: reset_7d_later.clone(),
                    window_minutes: Some(10_080),
                },
                usage::UsageWindow {
                    label: "5h".into(),
                    scope: None,
                    used_percent: 15.0,
                    resets_at: reset_5h.clone(),
                    window_minutes: Some(300),
                },
                usage::UsageWindow {
                    label: "Claude and GPT · 7d".into(),
                    scope: Some("Claude and GPT".into()),
                    used_percent: 6.0,
                    resets_at: reset_7d_later,
                    window_minutes: Some(10_080),
                },
                usage::UsageWindow {
                    label: "Claude and GPT · 5h".into(),
                    scope: Some("Claude and GPT".into()),
                    used_percent: 11.0,
                    resets_at: reset_5h.clone(),
                    window_minutes: Some(300),
                },
            ],
        );
        usage::note_live(
            "antigravity",
            Some(&acct_2_path),
            vec![
                usage::UsageWindow {
                    label: "7d".into(),
                    scope: None,
                    used_percent: 16.0,
                    resets_at: reset_7d_soon.clone(),
                    window_minutes: Some(10_080),
                },
                usage::UsageWindow {
                    label: "5h".into(),
                    scope: None,
                    used_percent: 11.0,
                    resets_at: reset_5h.clone(),
                    window_minutes: Some(300),
                },
                usage::UsageWindow {
                    label: "Claude and GPT · 7d".into(),
                    scope: Some("Claude and GPT".into()),
                    used_percent: 100.0,
                    resets_at: reset_7d_soon,
                    window_minutes: Some(10_080),
                },
                usage::UsageWindow {
                    label: "Claude and GPT · 5h".into(),
                    scope: Some("Claude and GPT".into()),
                    used_percent: 100.0,
                    resets_at: reset_5h,
                    window_minutes: Some(300),
                },
            ],
        );

        for model in ["claude-opus-5-5", "claude-sonnet-5-5", "gpt-5"] {
            let placing = Placing {
                model: Some(model.into()),
                person: false,
                cwd: None,
            };
            assert_eq!(
                placement(&book, "antigravity", &placing, |_| true)
                    .map(|p| p.id)
                    .as_deref(),
                Some("builtin-antigravity"),
                "{model} must land on builtin-antigravity instead of exhausted acct-2"
            );
            assert!(is_full(&book, "antigravity", "acct-2", Some(model)));
            assert!(!is_full(
                &book,
                "antigravity",
                "builtin-antigravity",
                Some(model)
            ));
        }

        let gemini = Placing {
            model: Some("gemini-4-neon".into()),
            person: false,
            cwd: None,
        };
        assert_eq!(
            placement(&book, "antigravity", &gemini, |_| true)
                .map(|p| p.id)
                .as_deref(),
            Some("acct-2"),
            "Gemini models should still use acct-2 whose Gemini week refills sooner"
        );

        status::forget(Some("antigravity"), None);
        usage::forget("antigravity", None);
        usage::forget("antigravity", Some(&acct_2_path));
    }

    #[test]
    fn unpaid_account_overrides_stale_ultra_reading_and_recovers_when_cleared() {
        let now = 1_800_000_000_000_u64;
        let stale_ultra = usage::Reading {
            read_at: now - 5 * 24 * 3_600_000,
            usage: usage::Usage {
                provider: "claude".into(),
                plan: Some("ultra".into()),
                tier: Some("Ultra".into()),
                windows: vec![usage::UsageWindow {
                    label: "7d".into(),
                    scope: None,
                    used_percent: 56.0,
                    resets_at: Some(usage::UsageResetAt::Unix((now / 1000) - 3 * 86_400)),
                    window_minutes: Some(10_080),
                }],
                unavailable_reason: None,
                resets: None,
                light: false,
            },
        };

        let (read_at, resolved, problem) = resolved_account_usage(
            "claude",
            Some(stale_ultra.clone()),
            Some("Claude is rate limiting these requests. Try again soon".into()),
            Some(usage::SUBSCRIPTION_PAST_DUE.into()),
        );
        let resolved = resolved.expect("inactive usage");
        assert!(read_at.is_none());
        assert!(problem.is_none());
        assert!(resolved.is_subscription_inactive());
        assert!(resolved.tier.is_none());
        assert!(resolved.plan.is_none());
        assert!(resolved.windows.is_empty());
        assert_eq!(
            resolved.unavailable_reason.as_deref(),
            Some(usage::SUBSCRIPTION_PAST_DUE)
        );

        let (recovered_at, recovered, _) =
            resolved_account_usage("claude", Some(stale_ultra), None, None);
        assert!(recovered_at.is_some());
        assert_eq!(recovered.unwrap().tier.as_deref(), Some("Ultra"));
    }

    #[test]
    fn offered_drops_stale_past_reset_and_inactive_readings_from_allocation() {
        let now = 1_800_000_000_000_u64;
        let profile = |id: &str| Profile {
            id: id.into(),
            name: id.into(),
            provider: "claude".into(),
            accent: "#d97757".into(),
            executable_path: None,
            config_path: None,
            environment_keys: Vec::new(),
        };
        let stale_past_reset = usage::Reading {
            read_at: now - 5 * 24 * 3_600_000,
            usage: usage::Usage {
                provider: "claude".into(),
                plan: Some("ultra".into()),
                tier: Some("Ultra".into()),
                windows: vec![usage::UsageWindow {
                    label: "7d".into(),
                    scope: None,
                    used_percent: 90.0,
                    resets_at: Some(usage::UsageResetAt::Unix((now / 1000) - 86_400)),
                    window_minutes: Some(10_080),
                }],
                unavailable_reason: None,
                resets: None,
                light: false,
            },
        };
        let fresh_active = usage::Reading {
            read_at: now - 10_000,
            usage: usage::Usage {
                provider: "claude".into(),
                plan: Some("ultra".into()),
                tier: Some("Ultra".into()),
                windows: vec![usage::UsageWindow {
                    label: "7d".into(),
                    scope: None,
                    used_percent: 40.0,
                    resets_at: Some(usage::UsageResetAt::Unix((now / 1000) + 86_400)),
                    window_minutes: Some(10_080),
                }],
                unavailable_reason: None,
                resets: None,
                light: false,
            },
        };
        let candidates = vec![
            (profile("stale"), Some(stale_past_reset)),
            (profile("fresh"), Some(fresh_active)),
        ];
        let offered = offered("claude", &candidates, now);
        assert!(offered[0].usage.is_none());
        assert!(offered[1].usage.is_some());
        let picked = allocate::place(&offered, allocate::Chat::default(), now).expect("placed");
        assert_eq!(picked.id, "fresh");
    }

    #[test]
    fn blocked_antigravity_account_is_skipped_for_new_spawns_without_mid_chat_auto_switch() {
        let healthy_dir = tempfile::tempdir().expect("healthy dir");
        let blocked_dir = tempfile::tempdir().expect("blocked dir");
        for dir in [&healthy_dir, &blocked_dir] {
            let tokens = dir.path().join("antigravity-cli");
            std::fs::create_dir_all(&tokens).expect("tokens dir");
            std::fs::write(dir.path().join(".sikemux-account"), "").expect("account marker");
            std::fs::write(tokens.join("antigravity-oauth-token"), "tok").expect("oauth token");
        }
        let healthy_path = healthy_dir.path().to_string_lossy().into_owned();
        let blocked_path = blocked_dir.path().to_string_lossy().into_owned();

        status::remember(
            "antigravity",
            Some(&healthy_path),
            status::AgentStatus::Ready { account: None },
        );
        status::remember(
            "antigravity",
            Some(&blocked_path),
            status::AgentStatus::Ready { account: None },
        );

        let mut book = Book {
            profiles: vec![
                Profile {
                    id: "builtin-antigravity".into(),
                    name: "Antigravity".into(),
                    provider: "antigravity".into(),
                    accent: "#4285f4".into(),
                    executable_path: None,
                    config_path: Some(healthy_path.clone()),
                    environment_keys: Vec::new(),
                },
                Profile {
                    id: "profile-ruby".into(),
                    name: "Kishore Ruby".into(),
                    provider: "antigravity".into(),
                    accent: "#ef4444".into(),
                    executable_path: None,
                    config_path: Some(blocked_path.clone()),
                    environment_keys: Vec::new(),
                },
            ],
            selected: BTreeMap::from([("antigravity".into(), "profile-ruby".into())]),
            smart: true,
            projects: BTreeMap::new(),
        };

        assert!(
            !book.auto_switches("antigravity"),
            "Antigravity must keep accounts_by_hand mid-chat protection"
        );

        let verify_failure = crate::acp::failure::Failure {
            kind: FailureKind::Payment,
            title: "Google wants to confirm this account is yours".into(),
            details: Some("PERMISSION_DENIED (code 403): Verify your account to continue.".into()),
            resets_at: None,
            verify_at: Some("https://accounts.google.com/v3/signin/continue?plt=TOK".into()),
        };
        assert_eq!(
            payment_refusal_reason(&verify_failure),
            (
                usage::ACCOUNT_NEEDS_VERIFICATION,
                unpaid::VERIFICATION_HOLD_MS
            )
        );
        let license_failure = crate::acp::failure::Failure {
            kind: FailureKind::Payment,
            title: "You do not have a valid license of this product. (#3501)".into(),
            details: Some(
                "PERMISSION_DENIED (code 403): You do not have a valid license of this product. (#3501)"
                    .into(),
            ),
            resets_at: None,
            verify_at: None,
        };
        assert_eq!(
            payment_refusal_reason(&license_failure),
            (usage::LICENSE_REQUIRED, unpaid::HOLD_MS)
        );

        for (reason, hold_ms) in [
            (
                usage::ACCOUNT_NEEDS_VERIFICATION,
                unpaid::VERIFICATION_HOLD_MS,
            ),
            (usage::LICENSE_REQUIRED, unpaid::HOLD_MS),
        ] {
            unpaid::mark_for("antigravity", Some(&blocked_path), reason, hold_ms);
            assert!(
                !crate::agent_accounts::can_keep(
                    &book,
                    "antigravity",
                    "profile-ruby",
                    Path::new("/tmp"),
                ),
                "blocked profile must fail can_keep for {reason}"
            );
            assert!(crate::agent_accounts::can_keep(
                &book,
                "antigravity",
                "builtin-antigravity",
                Path::new("/tmp"),
            ));

            let placing = Placing {
                model: Some("gemini-4-neon".into()),
                person: false,
                cwd: Some(PathBuf::from("/tmp")),
            };
            assert_eq!(
                placement(&book, "antigravity", &placing, |_| true)
                    .map(|p| p.id)
                    .as_deref(),
                Some("builtin-antigravity"),
                "new spawns must skip blocked chosen account ({reason}) and pick healthy sibling"
            );
            assert_eq!(
                with_quota(&book, "antigravity", &placing)
                    .map(|p| p.id)
                    .as_deref(),
                Some("builtin-antigravity"),
            );

            let from_blocked =
                crate::agent_accounts::takers(&book, "antigravity", Some("profile-ruby"), false);
            assert_eq!(
                from_blocked
                    .others
                    .iter()
                    .map(|other| other.id.as_str())
                    .collect::<Vec<_>>(),
                vec!["builtin-antigravity"]
            );
            let from_healthy = crate::agent_accounts::takers(
                &book,
                "antigravity",
                Some("builtin-antigravity"),
                false,
            );
            assert!(from_healthy.others.is_empty());
            assert_eq!(
                from_healthy.none_because.as_deref(),
                Some("The other Antigravity accounts are currently unavailable")
            );
        }

        // Manual mode (smart = false) still respects accounts_by_hand.
        book.smart = false;
        assert_eq!(
            placement(&book, "antigravity", &Placing::default(), |_| true),
            None
        );

        unpaid::clear("antigravity", Some(&blocked_path));
        status::forget(Some("antigravity"), Some(&healthy_path));
        status::forget(Some("antigravity"), Some(&blocked_path));
    }

    #[test]
    fn grok_stays_visible_across_expired_token_and_transient_failures_without_flapping() {
        // Before any reading exists, single-account agents without an accounts roster stay hidden.
        assert!(!include_account_usage(false, false));

        // Once a persisted reading exists, Grok stays stably included whether a refresh just
        // returned GROK_EXPIRED, NO_LIMITS, a network error, or cleared after FAILED_TTL.
        let cached = usage::Reading {
            usage: usage::Usage {
                provider: "grok".into(),
                plan: None,
                tier: None,
                windows: vec![usage::UsageWindow::new(
                    None,
                    "7d",
                    32.0,
                    Some(usage::UsageResetAt::Iso("2026-12-30T00:00:00Z".into())),
                    Some(7 * 24 * 60),
                )],
                unavailable_reason: None,
                resets: None,
                light: true,
            },
            read_at: 1_700_000_000_000,
        };

        for problem in [
            None,
            Some(crate::agent_accounts::plan_limits::GROK_EXPIRED.to_owned()),
            Some(crate::agent_accounts::plan_limits::NO_LIMITS.to_owned()),
            Some("Could not reach the usage service".to_owned()),
        ] {
            let (read_at, usage, resolved_problem) =
                resolved_account_usage("grok", Some(cached.clone()), problem.clone(), None);
            assert_eq!(read_at, Some(cached.read_at));
            assert!(usage.is_some());
            assert_eq!(resolved_problem, problem);
            assert!(
                include_account_usage(false, usage.is_some()),
                "Grok must stay visible when cached reading exists (problem={problem:?})"
            );
        }
    }

    #[test]
    fn signed_in_as_uses_local_email_when_account_not_checked_and_hides_signed_out() {
        let dir = tempfile::tempdir().expect("temp dir");
        let cli_dir = dir.path().join("antigravity-cli");
        std::fs::create_dir_all(&cli_dir).expect("cli dir");
        std::fs::write(dir.path().join(".sikemux-account"), "").expect("marker");
        std::fs::write(
            cli_dir.join("antigravity-oauth-token"),
            r#"{"id_token_email":"member@example.com"}"#,
        )
        .expect("token");
        let path = dir.path().to_string_lossy().into_owned();

        status::forget(Some("antigravity"), Some(&path));
        let before_check = signed_in_as("antigravity", "Antigravity", Some(&path));
        assert_eq!(before_check.email.as_deref(), Some("member@example.com"));

        // Remembered sign-out must not leak local email from files.
        status::remember(
            "antigravity",
            Some(&path),
            status::AgentStatus::signed_out(),
        );
        let signed_out = signed_in_as("antigravity", "Antigravity", Some(&path));
        assert_eq!(signed_out.email, None);
        assert_eq!(signed_out.name, None);

        // Remembered sign-out after a prior checked identity must clear and never leak it.
        let generation = status::generation();
        status::keep(
            "antigravity",
            Some(&path),
            &status::Checked {
                status: status::AgentStatus::Ready { account: None },
                account: Some(Ok(status::AccountStatus {
                    signed_in: true,
                    name: Some("Alex Mercer".into()),
                    email: Some("member@example.com".into()),
                    ..Default::default()
                })),
            },
            generation,
        );
        let checked = signed_in_as("antigravity", "Antigravity", Some(&path));
        assert_eq!(checked.name.as_deref(), Some("Alex Mercer"));
        assert_eq!(checked.email.as_deref(), Some("member@example.com"));

        status::remember(
            "antigravity",
            Some(&path),
            status::AgentStatus::signed_out(),
        );
        let after_sign_out = signed_in_as("antigravity", "Antigravity", Some(&path));
        assert_eq!(after_sign_out.email, None);
        assert_eq!(after_sign_out.name, None);
        let (known_checked, _) = status::known("antigravity", Some(&path)).expect("known");
        assert!(known_checked.status.is_signed_out());
        assert!(known_checked.account.is_none());

        status::forget(Some("antigravity"), Some(&path));
    }
}
