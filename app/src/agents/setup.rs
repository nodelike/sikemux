//! Every agent Sikemux can set up here, as the core lists them, and installs and
//! sign-ins run with the agent's own command where the person can watch it, in a box
//! over the window.

use std::collections::HashMap;
use std::future::Future;
use std::pin::pin;
use std::rc::Rc;
use std::task::Poll;
use std::time::Duration;

use gpui_kit::{
    div, px, size, AnyElement, Context, Entity, FocusHandle, IntoElement, ParentElement, Pixels,
    Size, Styled, Window,
};
use sikemux_agents::agent_accounts::status::AgentStatus;
use sikemux_agents::agent_accounts::status::FREE_MODELS;
use sikemux_calls::agent_accounts::Account;
use sikemux_calls::agent_accounts::Forget;
use sikemux_calls::agent_accounts::Installed;
use sikemux_calls::agent_updates::InstallAgent;
use sikemux_calls::agent_updates::UpdateAgents;
use sikemux_calls::agent_updates::Updating;
use sikemux_calls::call;
use sikemux_calls::params::NoParams;
use sikemux_calls::plugins::SyncSignInHarnessParams;
use sikemux_view::prefs::PreferenceChange;
use sikemux_wire::protocol::{SessionId, TerminalSpawn};
use tokio::sync::oneshot;

use crate::core::{Ask, Target, TerminalAsk};
use crate::hosts::Place;
use crate::theme::{self, Tokens, SPACE_2};
use crate::ui;
use crate::ui::dialog;
use crate::ui::sign_in;
use crate::ui::Clicks;
use crate::workbench::Workbench;

const BOX_WIDTH: f32 = 620.;
const TERMINAL_WIDTH: f32 = 572.;
const TERMINAL_HEIGHT: f32 = 220.;
const LOCAL_READ_TIMEOUT: Duration = Duration::from_secs(15);
const REMOTE_READ_TIMEOUT: Duration = Duration::from_secs(12);
const FORGET_TIMEOUT: Duration = Duration::from_secs(5);

pub struct Found {
    pub kind: String,
    pub label: String,
    pub about: String,
    /// It runs free models with no account or key.
    pub free_models: bool,
    install: Option<String>,
    login: Option<Vec<String>>,
    /// Where its program is, once found.
    program: Option<String>,
    pub status: AgentStatus,
    /// The release installed, the releases its chats run, and the newest out.
    pub version: Option<String>,
    pub running: Vec<String>,
    pub latest: Option<String>,
    pub updating: Option<Updating>,
    /// The models updating lets it run.
    pub unlocks: Vec<String>,
}

impl Found {
    /// The newer release it can update to, while it is not updating already.
    pub fn update_to(&self) -> Option<&str> {
        let (version, latest) = (self.version.as_deref()?, self.latest.as_deref()?);
        let ready = !matches!(
            self.status,
            AgentStatus::Missing | AgentStatus::Broken { .. }
        );
        (ready && sikemux_calls::agent_updates::is_newer(latest, version)).then_some(latest)
    }

    /// Whether an update of it waits or runs.
    pub fn updating_now(&self) -> bool {
        matches!(
            self.updating,
            Some(Updating::Queued | Updating::Running { .. })
        )
    }

    /// Whether Sikemux knows how to install it.
    pub fn has_install(&self) -> bool {
        self.install.is_some()
    }
}

/// The agents on an account host, as its core lists them.
pub struct Elsewhere {
    pub host: String,
    pub found: Vec<Found>,
}

/// How many exits are kept in case a spawn's reply is still on its way.
const MAX_EXITS_KEPT: usize = 16;

#[derive(Clone)]
enum Phase {
    Running,
    Checking,
    Done(Option<AgentStatus>),
    Failed(Option<u32>),
    /// The terminal would not start.
    Refused(String),
}

/// An install or sign-in running where the person can watch it.
#[derive(Clone)]
pub struct Sheet {
    install: bool,
    kind: String,
    label: String,
    shown: String,
    /// The command the sheet runs, in /bin/sh on macOS and Linux and in the login shell on
    /// Windows; the sheet ends with its exit code.
    command: String,
    env: HashMap<String, String>,
    session: Option<SessionId>,
    /// The core has listed its session, so its leaving the list means it ended.
    seen: bool,
    phase: Phase,
}

/// Which of its two jobs a sheet is at.
#[derive(Clone, Copy, PartialEq)]
pub enum Doing {
    Installing,
    SigningIn,
}

impl Sheet {
    /// What it runs, as the person would read it.
    pub fn shown_command(&self) -> &str {
        &self.shown
    }

    fn doing(&self) -> Doing {
        match self.install {
            true => Doing::Installing,
            false => Doing::SigningIn,
        }
    }

    /// Whether running it again may get further: it stopped short, or left the agent signed out.
    fn can_run_again(&self) -> bool {
        match &self.phase {
            Phase::Failed(_) | Phase::Refused(_) => true,
            Phase::Done(Some(AgentStatus::SignedOut)) => !self.install,
            Phase::Running | Phase::Checking | Phase::Done(_) => false,
        }
    }
}

/// The agents found, once the core has said, the sheet while one shows, and the installs
/// started from a chat's model menu or the add-provider dialog, which run with no sheet.
#[derive(Default)]
pub struct Setup {
    pub found: Option<Vec<Found>>,
    /// The agents on each account host reached, for updating them from here.
    pub elsewhere: Vec<Elsewhere>,
    sheet: Option<Sheet>,
    behind: Vec<Sheet>,
    /// An install or sign-in ended, however it did, since this was last cleared.
    pub ended: bool,
    /// Status is being read again at the person's asking.
    pub checking: bool,
    /// Why the initial load of this host's agents failed, while `found` is still absent.
    pub load_error: Option<String>,
    /// Incremented on each read so late answers from a previous read are dropped.
    read_generation: u64,
    /// A read is due shortly, to follow an account host's update.
    following: bool,
    /// The last exits heard, for a command whose spawn reply came after its exit.
    exits: Vec<(SessionId, Option<u32>)>,
    /// Open in-transcript sign-in cards waiting on a remote harness install `(host_id, kind) -> card_agent_id`.
    card_waits: HashMap<(Option<String>, String), String>,
    remote_installs: HashMap<(String, String), RemoteInstall>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum RemoteInstall {
    Starting { accepted: bool },
    Failed(String),
}

/// How an install running with no sheet is going.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Installing {
    Running,
    Failed,
}

impl Setup {
    /// The agents found on the host at `place`, once its core has said.
    pub fn on(&self, place: &Place) -> Option<&[Found]> {
        match place {
            Place::This => self.found.as_deref(),
            Place::Account(host) => (self.elsewhere.iter())
                .find(|each| &each.host == host)
                .map(|each| each.found.as_slice()),
        }
    }

    /// Whether the host at `place` has listed its agents.
    pub fn knows(&self, place: &Place) -> bool {
        self.on(place).is_some()
    }

    /// The sheet running `session`, shown or not.
    fn running(&mut self, session: SessionId) -> Option<&mut Sheet> {
        self.sheet
            .iter_mut()
            .chain(self.behind.iter_mut())
            .find(|sheet| sheet.session == Some(session))
    }

    /// What the sheet is doing to `kind`, while it still is.
    pub fn underway(&self, kind: &str) -> Option<Doing> {
        let sheet = self.sheet.as_ref().filter(|sheet| sheet.kind == kind)?;
        matches!(sheet.phase, Phase::Running | Phase::Checking).then(|| sheet.doing())
    }

    /// What the sheet tried to do to `kind`, when it failed and is still up.
    pub fn failure(&self, kind: &str) -> Option<Doing> {
        let sheet = self.sheet.as_ref().filter(|sheet| sheet.kind == kind)?;
        matches!(sheet.phase, Phase::Failed(_) | Phase::Refused(_)).then(|| sheet.doing())
    }

    /// Whether the sheet shows `session`, whose last output stays readable after it ends.
    pub fn shows(&self, session: SessionId) -> bool {
        self.sheet
            .as_ref()
            .is_some_and(|sheet| sheet.session == Some(session))
    }

    /// How the sheet's command stands, in a sentence.
    pub fn sheet_state(&self) -> Option<String> {
        self.sheet.as_ref().map(state)
    }

    /// Whether a sheet is up, running or not.
    pub fn shown(&self) -> bool {
        self.sheet.is_some()
    }

    /// Whether the sheet's command stopped short.
    pub fn sheet_failed(&self) -> bool {
        self.sheet
            .as_ref()
            .is_some_and(|sheet| matches!(sheet.phase, Phase::Failed(_) | Phase::Refused(_)))
    }

    /// Whether the sheet's command is still going, which another must wait for.
    pub fn busy(&self) -> bool {
        self.sheet
            .as_ref()
            .is_some_and(|sheet| matches!(sheet.phase, Phase::Running | Phase::Checking))
    }

    /// Forgets the sheet once its command is over, leaving one still running to Settings.
    pub fn drop_finished(&mut self) {
        if !self.busy() {
            self.sheet = None;
        }
    }

    /// How the install of `kind` started with no sheet is going.
    pub fn installing(&self, kind: &str) -> Option<Installing> {
        let sheet = self.behind.iter().find(|sheet| sheet.kind == kind)?;
        Some(match sheet.phase {
            Phase::Running | Phase::Checking => Installing::Running,
            _ => Installing::Failed,
        })
    }

    pub fn installing_on(&self, place: &Place, kind: &str) -> Option<Installing> {
        match place {
            Place::This => self.installing(kind),
            Place::Account(host) => {
                if let Some(state) = self.remote_installs.get(&(host.clone(), kind.to_owned())) {
                    return Some(match state {
                        RemoteInstall::Starting { .. } => Installing::Running,
                        RemoteInstall::Failed(_) => Installing::Failed,
                    });
                }
                let found = self
                    .on(place)
                    .and_then(|list| list.iter().find(|agent| agent.kind == kind))?;
                if !matches!(
                    found.status,
                    AgentStatus::Missing | AgentStatus::Broken { .. }
                ) {
                    return None;
                }
                match &found.updating {
                    Some(Updating::Queued | Updating::Running { .. }) => Some(Installing::Running),
                    Some(Updating::Failed { .. }) => Some(Installing::Failed),
                    None => None,
                }
            }
        }
    }

    pub fn install_detail_on(&self, place: &Place, kind: &str) -> Option<&str> {
        let Place::Account(host) = place else {
            return None;
        };
        if let Some(RemoteInstall::Failed(reason)) =
            self.remote_installs.get(&(host.clone(), kind.to_owned()))
        {
            return Some(reason.as_str());
        }
        let found = self
            .on(place)
            .and_then(|list| list.iter().find(|agent| agent.kind == kind))?;
        if !matches!(
            found.status,
            AgentStatus::Missing | AgentStatus::Broken { .. }
        ) {
            return None;
        }
        match &found.updating {
            Some(Updating::Running { said }) => said.as_deref(),
            Some(Updating::Failed { reason }) => Some(reason.as_str()),
            _ => None,
        }
    }

    fn note_remote_install_started(&mut self, host: String, kind: String) {
        self.remote_installs
            .insert((host, kind), RemoteInstall::Starting { accepted: false });
    }

    fn note_remote_install_rpc(&mut self, host: &str, kind: &str, result: Result<(), String>) {
        let key = (host.to_owned(), kind.to_owned());
        match result {
            Ok(()) => {
                if let Some(RemoteInstall::Starting { accepted }) =
                    self.remote_installs.get_mut(&key)
                {
                    *accepted = true;
                }
            }
            Err(reason) => {
                self.remote_installs
                    .insert(key, RemoteInstall::Failed(reason));
            }
        }
    }

    fn begin_read(&mut self, reached_hosts: &[String]) -> u64 {
        self.read_generation = self.read_generation.wrapping_add(1);
        self.checking = true;
        self.load_error = None;
        self.elsewhere
            .retain(|each| reached_hosts.iter().any(|host| host == &each.host));
        self.read_generation
    }

    fn apply_local_result(&mut self, generation: u64, result: Result<Vec<Found>, String>) -> bool {
        if self.read_generation != generation {
            return false;
        }
        self.checking = false;
        match result {
            Ok(found) => {
                self.load_error = None;
                self.found = Some(found);
            }
            Err(error) => {
                if self.found.is_none() {
                    self.load_error = Some(error);
                }
            }
        }
        true
    }

    fn apply_remote_result(&mut self, generation: u64, host: String, found: Vec<Found>) -> bool {
        if self.read_generation != generation {
            return false;
        }
        for agent in &found {
            let key = (host.clone(), agent.kind.clone());
            let installed = !matches!(
                agent.status,
                AgentStatus::Missing | AgentStatus::Broken { .. }
            );
            let clear = agent.updating.is_some()
                || installed
                || matches!(
                    self.remote_installs.get(&key),
                    Some(RemoteInstall::Starting { accepted: true })
                );
            if clear {
                self.remote_installs.remove(&key);
            }
        }
        match self.elsewhere.iter_mut().find(|each| each.host == host) {
            Some(existing) => existing.found = found,
            None => self.elsewhere.push(Elsewhere { host, found }),
        }
        true
    }
}

async fn within<T>(
    future: impl Future<Output = Result<T, String>>,
    timer: impl Future<Output = ()>,
    timed_out: &'static str,
) -> Result<T, String> {
    let mut future = pin!(future);
    let mut timer = pin!(timer);
    std::future::poll_fn(|cx| {
        if let Poll::Ready(result) = future.as_mut().poll(cx) {
            return Poll::Ready(result);
        }
        if timer.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Err(timed_out.to_owned()));
        }
        Poll::Pending
    })
    .await
}

async fn within_timeout<T>(
    future: impl Future<Output = Result<T, String>>,
    executor: &gpui_kit::BackgroundExecutor,
    timeout: Duration,
    timed_out: &'static str,
) -> Result<T, String> {
    within(future, executor.timer(timeout), timed_out).await
}

/// Draws the agents and the sheet again, on Settings or the welcome over the stage, and lets
/// the messages that waited for an install go once it ended.
fn redraw(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    bench.parts.redraw_stage(cx);
    cx.notify();
    crate::chat::installs_moved(bench, cx);
}

/// What the agent `kind` finds itself to be, on the account it runs on now.
async fn availability(
    asks: &tokio::sync::mpsc::UnboundedSender<Ask>,
    kind: &str,
    config: Option<String>,
) -> (AgentStatus, Option<String>) {
    let asked = Target::here(asks).request_typed::<call::AgentAvailability>(Account {
        provider: kind.to_owned(),
        config_path: config,
    });
    match asked.await {
        Ok(found) => (
            found.status,
            found
                .program
                .map(|program| program.to_string_lossy().into_owned()),
        ),
        Err(_) => (AgentStatus::Missing, None),
    }
}

/// What the core's listing says of each agent, with what the catalog adds.
fn found_of(bench: &Workbench, listed: Vec<Installed>) -> Vec<Found> {
    listed
        .into_iter()
        .map(|agent| {
            let entry = bench.reads.catalog.kind(&agent.kind);
            Found {
                about: entry.map(|entry| entry.about.clone()).unwrap_or_default(),
                free_models: entry.is_some_and(|entry| entry.free_models),
                install: entry.and_then(|entry| entry.install.clone()),
                login: entry.and_then(|entry| entry.login.clone()),
                program: agent.available.then_some(agent.command),
                status: agent.status,
                label: agent.label,
                kind: agent.kind,
                version: agent.version,
                running: agent.running,
                latest: agent.latest,
                updating: agent.updating,
                unlocks: agent.unlocks,
            }
        })
        .collect()
}

/// Asks this host's core which agents are here, with those it can install that are not, and
/// independently asks each account host reached which agents it has so a slow or unreachable
/// peer never blocks this host's list.
pub fn read(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    let asks = bench.asks.clone();
    let hosts: Vec<String> = (bench.feeds.hosts())
        .filter(|(_, feed)| feed.reached)
        .map(|(host, _)| host.clone())
        .collect();
    let had_error = bench.agent_setup.load_error.is_some();
    let generation = bench.agent_setup.begin_read(&hosts);
    if had_error {
        redraw(bench, cx);
    }
    let here_asks = asks.clone();
    cx.spawn(async move |bench, cx| {
        let asked = Target::here(&here_asks).request_typed::<call::AgentSetup>(NoParams {});
        let result = within_timeout(
            asked,
            cx.background_executor(),
            LOCAL_READ_TIMEOUT,
            "Timed out looking for agents on this host.",
        )
        .await;
        let _ = bench.update(cx, |bench, cx| {
            let was_updating = updating_kinds(&bench.agent_setup);
            let mapped = result.map(|listed| found_of(bench, listed));
            if !bench.agent_setup.apply_local_result(generation, mapped) {
                return;
            }
            tell_updated(bench, was_updating, cx);
            follow_updates(bench, cx);
            redraw(bench, cx);
        });
    })
    .detach();
    for host in hosts {
        read_host_for(&asks, host, generation, cx);
    }
}

/// Reads the agents on one newly reached account host without disturbing this host's list.
pub fn read_host(bench: &Workbench, host: String, cx: &mut Context<Workbench>) {
    let generation = bench.agent_setup.read_generation;
    read_host_for(&bench.asks, host, generation, cx);
}

fn read_host_for(
    asks: &tokio::sync::mpsc::UnboundedSender<Ask>,
    host: String,
    generation: u64,
    cx: &mut Context<Workbench>,
) {
    let asks = asks.clone();
    cx.spawn(async move |bench, cx| {
        let asked = Target::new(&asks, Place::Account(host.clone()))
            .request_typed::<call::AgentSetup>(NoParams {});
        let result = within_timeout(
            asked,
            cx.background_executor(),
            REMOTE_READ_TIMEOUT,
            "Timed out looking for agents on remote host.",
        )
        .await;
        let Ok(listed) = result else {
            return;
        };
        let _ = bench.update(cx, |bench, cx| {
            let was_updating = updating_kinds(&bench.agent_setup);
            let found = found_of(bench, listed);
            if !bench
                .agent_setup
                .apply_remote_result(generation, host, found)
            {
                return;
            }
            tell_updated(bench, was_updating, cx);
            follow_updates(bench, cx);
            redraw(bench, cx);
        });
    })
    .detach();
}

/// Each agent whose install or update waits or runs, by the host it is on, none for this one,
/// along with whether it was missing before it finished.
fn updating_kinds(setup: &Setup) -> Vec<(Option<String>, String, bool)> {
    let here = (setup.found.iter().flatten()).map(|agent| (None, agent));
    let there = (setup.elsewhere.iter()).flat_map(|host| {
        host.found
            .iter()
            .map(|agent| (Some(host.host.clone()), agent))
    });
    here.chain(there)
        .filter(|(_, agent)| agent.updating_now())
        .map(|(host, agent)| {
            (
                host,
                agent.kind.clone(),
                matches!(
                    agent.status,
                    AgentStatus::Missing | AgentStatus::Broken { .. }
                ),
            )
        })
        .collect()
}

/// Says which installs or updates finished since the last read, and how.
fn tell_updated(
    bench: &mut Workbench,
    was: Vec<(Option<String>, String, bool)>,
    cx: &mut Context<Workbench>,
) {
    for (host, kind, was_missing) in was {
        let found = match &host {
            None => bench.agent_setup.found.as_deref(),
            Some(host) => (bench.agent_setup.elsewhere.iter())
                .find(|each| &each.host == host)
                .map(|each| each.found.as_slice()),
        };
        let Some(agent) = found.and_then(|found| found.iter().find(|agent| agent.kind == kind))
        else {
            continue;
        };
        if agent.updating_now() {
            continue;
        }
        let failed = match &agent.updating {
            Some(Updating::Failed { reason }) => Some(reason.clone()),
            _ => None,
        };
        let missing_now = matches!(
            agent.status,
            AgentStatus::Missing | AgentStatus::Broken { .. }
        );
        let ready_now = matches!(agent.status, AgentStatus::Ready { .. });
        let sync = SyncSignInHarnessParams {
            kind: kind.clone(),
            host_id: host.clone(),
            missing: missing_now,
            signed_in: ready_now,
            failed: failed.clone(),
        };
        if let Some(card_agent_id) = bench
            .agent_setup
            .card_waits
            .remove(&(host.clone(), kind.clone()))
        {
            bench
                .chat_target(&card_agent_id)
                .call_typed::<call::SyncSignInHarness>(sync);
        } else if host.is_some() {
            Target::here(&bench.asks).call_typed::<call::SyncSignInHarness>(sync);
        }
        let on = host.map(|host| bench.host_name(&host));
        let agent_name = &agent.label;
        let note = match (&agent.updating, &agent.version, on, was_missing) {
            (Some(Updating::Failed { .. }), _, None, true) => {
                crate::toast::error(t!("{agent} did not install", agent = agent_name))
            }
            (Some(Updating::Failed { .. }), _, Some(host), true) => crate::toast::error(t!(
                "{agent} did not install on {host}",
                agent = agent_name,
                host = host
            )),
            (Some(Updating::Failed { .. }), _, None, false) => {
                crate::toast::error(t!("{agent} did not update", agent = agent_name))
            }
            (Some(Updating::Failed { .. }), _, Some(host), false) => crate::toast::error(t!(
                "{agent} did not update on {host}",
                agent = agent_name,
                host = host
            )),
            (_, Some(version), None, true) => crate::toast::success(t!(
                "{agent} {version} installed",
                agent = agent_name,
                version = version
            )),
            (_, Some(version), Some(host), true) => crate::toast::success(t!(
                "{agent} {version} installed on {host}",
                agent = agent_name,
                version = version,
                host = host
            )),
            (_, None, None, true) => {
                crate::toast::success(t!("{agent} installed", agent = agent_name))
            }
            (_, None, Some(host), true) => crate::toast::success(t!(
                "{agent} installed on {host}",
                agent = agent_name,
                host = host
            )),
            (_, Some(version), None, false) => crate::toast::success(t!(
                "{agent} updated to {version}",
                agent = agent_name,
                version = version
            )),
            (_, Some(version), Some(host), false) => crate::toast::success(t!(
                "{agent} updated to {version} on {host}",
                agent = agent_name,
                version = version,
                host = host
            )),
            (_, None, None, false) => {
                crate::toast::success(t!("{agent} updated", agent = agent_name))
            }
            (_, None, Some(host), false) => crate::toast::success(t!(
                "{agent} updated on {host}",
                agent = agent_name,
                host = host
            )),
        };
        bench.notify(note, cx);
    }
}

/// Reads again shortly while an account host updates an agent, as only this host's core
/// tells the window when its agents change.
fn follow_updates(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    let elsewhere =
        (bench.agent_setup.elsewhere.iter()).any(|host| host.found.iter().any(Found::updating_now));
    if !elsewhere || bench.agent_setup.following {
        return;
    }
    bench.agent_setup.following = true;
    cx.spawn(async move |bench, cx| {
        cx.background_executor()
            .timer(std::time::Duration::from_secs(2))
            .await;
        let _ = bench.update(cx, |bench, cx| {
            bench.agent_setup.following = false;
            read(bench, cx);
        });
    })
    .detach();
}

/// Installs the agent `kind` on the host at `place` through the owner-only `installAgent` RPC.
pub fn install(bench: &mut Workbench, place: Place, kind: String, cx: &mut Context<Workbench>) {
    install_for_card(bench, place, kind, None, cx);
}

/// Installs `kind` on `place` and notifies an open sign-in card on `card_agent_id` once done.
pub fn install_for_card(
    bench: &mut Workbench,
    place: Place,
    kind: String,
    card_agent_id: Option<String>,
    cx: &mut Context<Workbench>,
) {
    let host_key = match &place {
        Place::This => None,
        Place::Account(host) => Some(host.clone()),
    };
    if let Some(host) = &host_key {
        bench
            .agent_setup
            .note_remote_install_started(host.clone(), kind.clone());
        redraw(bench, cx);
    }
    if let Some(card_agent_id) = card_agent_id {
        bench
            .agent_setup
            .card_waits
            .insert((host_key.clone(), kind.clone()), card_agent_id);
    }
    let label = bench.agent_name(&kind).to_owned();
    let note = match &host_key {
        Some(host) => crate::toast::info(t!(
            "Installing {agent} on {host}…",
            agent = label,
            host = bench.host_name(host)
        )),
        None => crate::toast::info(t!("Installing {agent}…", agent = label)),
    };
    bench.notify(note, cx);
    let asked = Target::new(&bench.asks, place).request_typed::<call::InstallAgent>(InstallAgent {
        kind: kind.clone(),
        arch: None,
    });
    cx.spawn(async move |bench, cx| {
        let answer = asked.await;
        let _ = bench.update(cx, |bench, cx| {
            if let Some(host) = &host_key {
                bench.agent_setup.note_remote_install_rpc(
                    host,
                    &kind,
                    answer.as_ref().map(|_| ()).map_err(Clone::clone),
                );
            }
            if let Err(error) = answer {
                if let Some(card_agent_id) = bench
                    .agent_setup
                    .card_waits
                    .remove(&(host_key.clone(), kind.clone()))
                {
                    bench
                        .chat_target(&card_agent_id)
                        .call_typed::<call::SyncSignInHarness>(SyncSignInHarnessParams {
                            kind,
                            host_id: host_key.clone(),
                            missing: true,
                            signed_in: false,
                            failed: Some(error.clone()),
                        });
                }
                bench.notify(
                    crate::toast::error(t!("Could not install: {error}", error = error)),
                    cx,
                );
                redraw(bench, cx);
            }
            match &host_key {
                Some(host) if bench.agent_setup.found.is_some() => {
                    read_host(bench, host.clone(), cx);
                }
                _ => read(bench, cx),
            }
        });
    })
    .detach();
}

/// Updates the agents `kinds` on the host at `place`, or every one with a newer release out.
pub fn update(
    bench: &mut Workbench,
    place: Place,
    kinds: Vec<String>,
    cx: &mut Context<Workbench>,
) {
    let asked =
        Target::new(&bench.asks, place).request_typed::<call::UpdateAgents>(UpdateAgents { kinds });
    cx.spawn(async move |bench, cx| {
        let answer = asked.await;
        let _ = bench.update(cx, |bench, cx| {
            if let Err(error) = answer {
                bench.notify(
                    crate::toast::error(t!("Could not update: {error}", error = error)),
                    cx,
                );
            }
            read(bench, cx);
        });
    })
    .detach();
}

/// Updates every agent with a newer release out, on this host and every account host reached.
pub fn update_everywhere(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    let hosts: Vec<String> = (bench.agent_setup.elsewhere.iter())
        .filter(|host| host.found.iter().any(|agent| agent.update_to().is_some()))
        .map(|host| host.host.clone())
        .collect();
    for place in std::iter::once(Place::This).chain(hosts.into_iter().map(Place::Account)) {
        update(bench, place, Vec::new(), cx);
    }
}

/// Whether the agent can be started, as far as its own check can tell.
pub fn usable(status: &AgentStatus) -> bool {
    matches!(status, AgentStatus::Ready { .. } | AgentStatus::Unknown)
}

/// What the agent needs next, as the button that does it says, and the sheet that does it.
pub fn next_step(bench: &Workbench, agent: &Found) -> Option<(&'static str, Sheet)> {
    match agent.status {
        AgentStatus::Missing => installing(agent).map(|sheet| (t!("Install"), sheet)),
        AgentStatus::Broken { .. } => installing(agent).map(|sheet| (t!("Reinstall"), sheet)),
        AgentStatus::SignedOut => {
            let folder = bench
                .accounts
                .current(&agent.kind)
                .and_then(|profile| profile.config_path.clone());
            signing_in(&bench.reads.catalog, agent, folder.as_deref())
                .map(|sheet| (t!("Sign in"), sheet))
        }
        _ => None,
    }
}

pub fn status_label(status: &AgentStatus) -> &'static str {
    match status {
        AgentStatus::Missing => t!("Not installed"),
        AgentStatus::Broken { .. } => t!("Not working"),
        AgentStatus::SignedOut => t!("Signed out"),
        AgentStatus::Ready { account } => match account.as_deref() {
            Some("apiKey") => t!("Ready · API key"),
            Some("subscription") => t!("Ready · subscription"),
            Some(FREE_MODELS) => t!("Ready · free models"),
            _ => t!("Ready"),
        },
        AgentStatus::Unknown => t!("Found"),
    }
}

/// `word` as the shell reads it back whole.
fn quoted(word: &str) -> String {
    #[cfg(windows)]
    {
        format!("'{}'", word.replace('\'', "''"))
    }
    #[cfg(not(windows))]
    {
        format!("'{}'", word.replace('\'', "'\\''"))
    }
}

pub fn installing(agent: &Found) -> Option<Sheet> {
    Some(installer(&agent.kind, &agent.label, agent.install.clone()?))
}

/// The installer `command` of the agent `kind`, as the shell runs it.
pub fn installer(kind: &str, label: &str, command: String) -> Sheet {
    Sheet {
        install: true,
        kind: kind.to_owned(),
        label: label.to_owned(),
        shown: command.clone(),
        command,
        env: HashMap::new(),
        session: None,
        seen: false,
        phase: Phase::Running,
    }
}

/// Runs the agent's own sign-in in the sheet over the window, asking the core where its program
/// is when nothing has yet. Says so when it cannot start.
pub fn sign_in(
    bench: &mut Workbench,
    provider: &str,
    folder: Option<String>,
    cx: &mut Context<Workbench>,
) {
    if bench.agent_setup.found.is_some() {
        return start_sign_in(bench, provider, folder.as_deref(), cx);
    }
    let starting = t!(
        "Starting {agent}'s sign-in…",
        agent = bench.agent_name(provider)
    );
    bench.notify(crate::toast::info(starting), cx);
    let asked = Target::here(&bench.asks).request_typed::<call::AgentSetup>(NoParams {});
    let provider = provider.to_owned();
    cx.spawn(async move |bench, cx| {
        let listed = within_timeout(
            asked,
            cx.background_executor(),
            LOCAL_READ_TIMEOUT,
            "Timed out looking for agents on this host.",
        )
        .await;
        let _ = bench.update(cx, |bench, cx| match listed {
            Ok(listed) => {
                bench.agent_setup.load_error = None;
                bench.agent_setup.found = Some(found_of(bench, listed));
                start_sign_in(bench, &provider, folder.as_deref(), cx);
            }
            Err(why) => bench.notify(crate::toast::error(why), cx),
        });
    })
    .detach();
}

fn start_sign_in(
    bench: &mut Workbench,
    provider: &str,
    folder: Option<&str>,
    cx: &mut Context<Workbench>,
) {
    let mut found = bench.agent_setup.found.iter().flatten();
    let sheet = found
        .find(|found| found.kind == provider)
        .and_then(|found| signing_in(&bench.reads.catalog, found, folder));
    match sheet {
        Some(sheet) => run(bench, sheet, cx),
        None => {
            let why = t!(
                "{agent} can't be signed in from here. Sign in with its own command in a terminal.",
                agent = bench.agent_name(provider)
            );
            bench.notify(crate::toast::error(why), cx);
        }
    }
}

/// The agent's own sign-in, on the account folder it runs on now. `None` for one Sikemux signs
/// in, since the agent's own command would sign in the account it keeps itself.
pub fn signing_in(
    catalog: &crate::reads::Catalog,
    agent: &Found,
    folder: Option<&str>,
) -> Option<Sheet> {
    if folder.is_some() && catalog.by_hand(&agent.kind) {
        return None;
    }
    let args = agent.login.clone()?;
    let program = agent.program.clone().unwrap_or_else(|| agent.kind.clone());
    let shown = std::iter::once(agent.kind.clone())
        .chain(args.iter().cloned())
        .collect::<Vec<_>>()
        .join(" ");
    let variable = catalog.account_variable(&agent.kind);
    let words: Vec<String> = std::iter::once(program)
        .chain(args)
        .map(|word| quoted(&word))
        .collect();
    let mut env = HashMap::new();
    if let (Some(variable), Some(folder)) = (variable, folder) {
        env.insert(
            variable.to_owned(),
            sikemux_process::paths::account_dir(folder)
                .to_string_lossy()
                .into_owned(),
        );
    }
    #[cfg(windows)]
    let command = format!("& {}", words.join(" "));
    #[cfg(not(windows))]
    let command = words.join(" ");
    Some(Sheet {
        install: false,
        kind: agent.kind.clone(),
        label: agent.label.clone(),
        shown,
        command,
        env,
        session: None,
        seen: false,
        phase: Phase::Running,
    })
}

/// Starts the sheet's command in a terminal of its own, in the sheet over the window.
pub fn run(bench: &mut Workbench, sheet: Sheet, cx: &mut Context<Workbench>) {
    bench.agent_setup.sheet = Some(sheet.clone());
    start(bench, sheet, cx);
}

/// Installs the agent `kind` with its own installer, with no sheet over the window, unless an
/// install of it already runs.
pub fn install_behind(bench: &mut Workbench, kind: &str, cx: &mut Context<Workbench>) {
    if bench.agent_setup.installing(kind) == Some(Installing::Running) {
        return;
    }
    let Some(sheet) = catalog_installer(bench, kind) else {
        return;
    };
    bench.agent_setup.behind.retain(|each| each.kind != kind);
    bench.agent_setup.behind.push(sheet.clone());
    start(bench, sheet, cx);
}

/// Stops the install of `kind` that runs with no sheet, and forgets it.
pub fn cancel_behind(bench: &mut Workbench, kind: &str, cx: &mut Context<Workbench>) {
    let Some(at) = (bench.agent_setup.behind.iter()).position(|each| each.kind == kind) else {
        return;
    };
    let sheet = bench.agent_setup.behind.remove(at);
    if let (Some(session), Phase::Running) = (sheet.session, &sheet.phase) {
        let _ = bench.asks.send(Ask::Terminal(session, TerminalAsk::Kill));
    }
    redraw(bench, cx);
}

/// Shows the install of `kind` that ran with no sheet in the box over the window, where its
/// output says why it stopped.
pub fn show_install(bench: &mut Workbench, kind: &str, cx: &mut Context<Workbench>) {
    let Some(at) = bench
        .agent_setup
        .behind
        .iter()
        .position(|each| each.kind == kind)
    else {
        return;
    };
    let sheet = bench.agent_setup.behind.remove(at);
    bench.agent_setup.sheet = Some(sheet);
    redraw(bench, cx);
}

fn catalog_installer(bench: &Workbench, kind: &str) -> Option<Sheet> {
    let entry = bench.reads.catalog.kind(kind)?;
    Some(installer(kind, &entry.label, entry.install.clone()?))
}

/// Carries the sheet's command past the person's own shell, which may be fish or nu.
#[cfg(unix)]
const SHEET_COMMAND: &str = "SIKEMUX_SHEET_COMMAND";

/// What the person's shell starts with to run `command` in `/bin/sh` and end with its exit
/// code, and the environment that carries it.
#[cfg(unix)]
fn sheet_startup(command: &str) -> (String, HashMap<String, String>) {
    let startup = format!("exec /bin/sh -c 'eval \"${SHEET_COMMAND}\"'");
    (
        startup,
        HashMap::from([(SHEET_COMMAND.to_owned(), command.to_owned())]),
    )
}

#[cfg(any(windows, test))]
fn windows_sheet_startup(command: &str) -> String {
    format!(
        "$ProgressPreference = 'SilentlyContinue'\n\
         $ErrorActionPreference = 'Stop'\n\
         $global:LASTEXITCODE = 0\n\
         try {{\n\
         {command}\n\
         }} catch {{\n\
         [Console]::Error.WriteLine($_)\n\
         if ($LASTEXITCODE -and $LASTEXITCODE -ne 0) {{ exit $LASTEXITCODE }} else {{ exit 1 }}\n\
         }}\n\
         if (-not $?) {{ if ($LASTEXITCODE -and $LASTEXITCODE -ne 0) {{ exit $LASTEXITCODE }} else {{ exit 1 }} }}\n\
         if ($LASTEXITCODE -and $LASTEXITCODE -ne 0) {{ exit $LASTEXITCODE }}\n\
         exit 0"
    )
}

#[cfg(windows)]
fn sheet_startup(command: &str) -> (String, HashMap<String, String>) {
    (windows_sheet_startup(command), HashMap::new())
}

/// What the box leaves its terminal, inside its edge.
fn terminal_room() -> Size<Pixels> {
    let edge = (theme::border() + SPACE_2) * 2.;
    size(px(TERMINAL_WIDTH) - edge, px(TERMINAL_HEIGHT) - edge)
}

fn start(bench: &mut Workbench, sheet: Sheet, cx: &mut Context<Workbench>) {
    let (startup, mut env) = sheet_startup(&sheet.command);
    env.extend(sheet.env);
    let spawn = TerminalSpawn {
        cwd: sikemux_process::paths::home().map(|home| home.to_string_lossy().into_owned()),
        startup: Some(startup),
        env,
        ..TerminalSpawn::default()
    };
    let (started, session) = oneshot::channel();
    let (window, this) = (bench.window, cx.weak_entity());
    cx.defer(move |cx| {
        let _ = window.update(cx, |_, window, cx| {
            this.update(cx, |bench, _| {
                // Output already printed at another width would wrap again, its top out of sight.
                let (cols, rows) = crate::terminal::fit(bench, terminal_room(), window);
                let _ = bench.asks.send(Ask::Spawn {
                    spawn: Box::new(TerminalSpawn {
                        cols,
                        rows,
                        ..spawn
                    }),
                    started,
                });
            })
        });
    });
    let kind = sheet.kind;
    cx.spawn(async move |bench, cx| {
        let session = session.await;
        let _ = bench.update(cx, |bench, cx| {
            let setup = &mut bench.agent_setup;
            let waiting = setup
                .sheet
                .iter_mut()
                .chain(setup.behind.iter_mut())
                .find(|sheet| sheet.kind == kind && sheet.session.is_none());
            let refused = match (waiting, session) {
                (Some(sheet), Ok(Ok(session))) => {
                    sheet.session = Some(session);
                    false
                }
                (Some(sheet), Ok(Err(error))) => {
                    sheet.phase = Phase::Refused(error);
                    true
                }
                (Some(sheet), Err(_)) => {
                    sheet.phase = Phase::Refused(t!("the core is not connected").to_owned());
                    true
                }
                (None, Ok(Ok(session))) => {
                    let _ = bench.asks.send(Ask::Terminal(session, TerminalAsk::Kill));
                    false
                }
                (None, _) => false,
            };
            if refused {
                note_tried(bench);
            }
            settle(bench, cx);
            redraw(bench, cx);
        });
    })
    .detach();
    redraw(bench, cx);
}

/// Remembers that a step has ended, across a relaunch, so the setup can offer a way past it.
fn note_tried(bench: &mut Workbench) {
    bench.agent_setup.ended = true;
    let preferences = bench.preferences();
    if !preferences.onboarding_complete && !preferences.onboarding_tried {
        crate::settings::set(bench, PreferenceChange::OnboardingTried(true));
    }
}

/// Reads again where every agent stands, past what the core last heard.
pub fn recheck(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    bench.agent_setup.checking = true;
    bench.agent_setup.load_error = None;
    redraw(bench, cx);
    let forgot =
        Target::here(&bench.asks).request_typed::<call::ForgetAgentStatus>(Forget::default());
    cx.spawn(async move |bench, cx| {
        let _ = within_timeout(
            forgot,
            cx.background_executor(),
            FORGET_TIMEOUT,
            "Timed out clearing cached agent status.",
        )
        .await;
        let _ = bench.update(cx, read);
    })
    .detach();
}

/// Hears that a terminal's process ended, which comes before the core drops it from the list.
pub fn exited(
    bench: &mut Workbench,
    session: SessionId,
    code: Option<u32>,
    cx: &mut Context<Workbench>,
) {
    let setup = &mut bench.agent_setup;
    setup.exits.push((session, code));
    let over = setup.exits.len().saturating_sub(MAX_EXITS_KEPT);
    setup.exits.drain(..over);
    settle(bench, cx);
}

/// Moves on every sheet whose command ended, as the core's view says. A session the core has
/// dropped without saying how it ended counts as stopped, so the sheet never waits forever.
pub fn settle(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    let listed: Vec<(SessionId, Option<Option<u32>>)> = bench
        .this_view()
        .map_or(&[][..], |view| view.sessions.as_slice())
        .iter()
        .map(|session| (session.id, session.exit.as_ref().map(|exit| exit.code)))
        .collect();
    let has_view = bench.this_view().is_some();
    let setup = &mut bench.agent_setup;
    let exits = setup.exits.clone();
    let mut over = Vec::new();
    for sheet in setup.sheet.iter_mut().chain(setup.behind.iter_mut()) {
        let (Some(session), Phase::Running) = (sheet.session, &sheet.phase) else {
            continue;
        };
        let heard = exits.iter().find(|(id, _)| *id == session);
        match (heard, listed.iter().find(|(id, _)| *id == session)) {
            (Some((_, code)), _) => over.push((session, *code)),
            (None, Some((_, Some(code)))) => over.push((session, *code)),
            (None, Some(_)) => sheet.seen = true,
            (None, None) if sheet.seen && has_view => over.push((session, None)),
            (None, None) => {}
        }
    }
    for (session, code) in over {
        self::ended(bench, session, code, cx);
    }
}

/// Moves the sheet on once its command ended: looks for the agent again after it worked.
fn ended(
    bench: &mut Workbench,
    session: SessionId,
    code: Option<u32>,
    cx: &mut Context<Workbench>,
) {
    let Some(sheet) = bench.agent_setup.running(session) else {
        return;
    };
    if code != Some(0) {
        sheet.phase = Phase::Failed(code);
        note_tried(bench);
        read(bench, cx);
        return redraw(bench, cx);
    }
    sheet.phase = Phase::Checking;
    let kind = sheet.kind.clone();
    note_tried(bench);
    let config = bench
        .accounts
        .current(&kind)
        .and_then(|profile| profile.config_path.clone());
    let asks = bench.asks.clone();
    cx.spawn(async move |bench, cx| {
        let forgot = Target::here(&asks).request_typed::<call::ForgetAgentStatus>(Forget {
            provider: Some(kind.clone()),
            config_path: config.clone(),
        });
        let _ = forgot.await;
        let (status, _) = availability(&asks, &kind, config).await;
        let _ = bench.update(cx, |bench, cx| {
            let missing = matches!(status, AgentStatus::Missing | AgentStatus::Broken { .. });
            let ready = matches!(status, AgentStatus::Ready { .. });
            let found = !matches!(status, AgentStatus::Missing);
            let setup = &mut bench.agent_setup;
            if found {
                setup.behind.retain(|sheet| sheet.session != Some(session));
            }
            if let Some(sheet) = setup.running(session) {
                sheet.phase = Phase::Done(found.then_some(status));
            }
            if !missing || ready {
                Target::here(&bench.asks).call_typed::<call::SyncSignInHarness>(
                    SyncSignInHarnessParams {
                        kind: kind.clone(),
                        host_id: None,
                        missing,
                        signed_in: ready,
                        failed: None,
                    },
                );
            }
            read(bench, cx);
        });
    })
    .detach();
    redraw(bench, cx);
}

/// Closes the sheet, ending its command when it still runs.
pub fn close(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    let Some(sheet) = bench.agent_setup.sheet.take() else {
        return;
    };
    if matches!(sheet.phase, Phase::Running | Phase::Checking) {
        note_tried(bench);
    }
    if let (Some(session), Phase::Running) = (sheet.session, &sheet.phase) {
        let _ = bench.asks.send(Ask::Terminal(session, TerminalAsk::Kill));
    }
    redraw(bench, cx);
}

fn again(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    let Some(mut sheet) = bench.agent_setup.sheet.take() else {
        return;
    };
    sheet.session = None;
    sheet.seen = false;
    sheet.phase = Phase::Running;
    run(bench, sheet, cx);
}

fn state(sheet: &Sheet) -> String {
    let label = &sheet.label;
    match (&sheet.phase, sheet.install) {
        (Phase::Running, true) => t!("Running {label}'s own installer…", label = label),
        (Phase::Running, false) => t!(
            "Running {label}'s own sign-in. Finish it in the browser if one opened.",
            label = label
        ),
        (Phase::Checking, true) => t!("Installed. Looking for {label}…", label = label),
        (Phase::Checking, false) => t!("Checking {label}'s sign-in…", label = label),
        (Phase::Refused(error), _) => t!("Sikemux could not start it: {error}", error = error),
        (Phase::Failed(None), true) => t!("The installer stopped. Its output above says why.").to_owned(),
        (Phase::Failed(None), false) => t!("The sign-in stopped. Its output above says why.").to_owned(),
        (Phase::Failed(Some(code)), true) => t!(
            "The installer stopped with exit code {code}. Its output above says why.",
            code = code
        ),
        (Phase::Failed(Some(code)), false) => t!(
            "The sign-in stopped with exit code {code}. Its output above says why.",
            code = code
        ),
        (Phase::Done(None), true) => t!(
            "The installer finished, but Sikemux can't find {label} yet. Open a new terminal or restart Sikemux.",
            label = label
        ),
        (Phase::Done(Some(status)), true) => t!(
            "{label} is installed: {status}.",
            label = label,
            status = status_label(status).to_lowercase()
        ),
        (Phase::Done(Some(status @ AgentStatus::Ready { .. })), false) => t!(
            "{label} is signed in: {status}.",
            label = label,
            status = status_label(status).to_lowercase()
        ),
        (Phase::Done(Some(AgentStatus::SignedOut)), false) => t!(
            "{label} still reads as signed out. Try again, or check the output above.",
            label = label
        ),
        (Phase::Done(_), false) => t!(
            "The sign-in finished. Start a chat with {label} to use it.",
            label = label
        ),
    }
}

/// The sign-in box's words, terminal, state and buttons for the running command.
fn body(
    bench: &Workbench,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> Option<sign_in::Screen> {
    let sheet = bench.agent_setup.sheet.as_ref()?;
    let label = sheet.label.clone();
    let (title, lede) = match sheet.install {
        true => (
            t!("Install {agent}", agent = label),
            t!("Runs {agent}'s own installer on this host.", agent = label),
        ),
        false => (
            t!("Sign in to {agent}", agent = label),
            t!("Runs {agent}'s own login.", agent = label),
        ),
    };
    let on = |run: fn(&mut Workbench, &mut Context<Workbench>)| {
        let this = this.clone();
        move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut gpui_kit::App| this.update(cx, run)
    };
    let t = Tokens::get(cx).clone();
    let terminal = sheet.session.map(|session| {
        div()
            .flex_none()
            .w(px(TERMINAL_WIDTH))
            .h(px(TERMINAL_HEIGHT))
            .p(SPACE_2)
            .rounded(theme::radius_3())
            .border(crate::theme::border())
            .border_color(t.border)
            .bg(t.surface_sunken)
            .overflow_hidden()
            .text_left()
            .child(crate::terminal::pane(
                bench,
                this,
                &Place::This,
                &session.to_string(),
                cx,
            ))
    });
    let screen = sign_in::Screen::new("agent-sheet", ui::mark(&sheet.kind, 34., cx), title)
        .lede(lede)
        .children(terminal);
    let screen = match &sheet.phase {
        Phase::Running => screen.child(sign_in::waiting(
            "agent-sheet-waiting",
            match sheet.install {
                true => t!("Installing…"),
                false => t!("Finish signing in above"),
            },
            on(close),
            cx,
        )),
        Phase::Checking => screen.child(sign_in::waiting(
            "agent-sheet-checking",
            state(sheet),
            on(close),
            cx,
        )),
        Phase::Failed(_) | Phase::Refused(_) | Phase::Done(_) if sheet.can_run_again() => screen
            .child(sign_in::error(state(sheet), cx))
            .child(
                ui::Button::new("agent-sheet-again", t!("Try again"), ui::Variant::Primary)
                    .wide()
                    .on_click(on(again)),
            )
            .child(
                sign_in::links()
                    .child(sign_in::link("agent-sheet-close", t!("Close"), cx).clicks(on(close))),
            ),
        Phase::Failed(_) | Phase::Refused(_) | Phase::Done(_) => {
            screen.child(sign_in::note(state(sheet), cx)).child(
                ui::Button::new("agent-sheet-done", t!("Done"), ui::Variant::Primary)
                    .wide()
                    .on_click(on(close)),
            )
        }
    };
    Some(screen)
}

/// What takes the keys in the running command's terminal, once it has been drawn.
fn terminal_focus(bench: &Workbench) -> Option<FocusHandle> {
    let session = bench.agent_setup.sheet.as_ref()?.session?;
    bench.terminals.focus_of(&Place::This, session)
}

/// The install or sign-in box over the window while one shows. Its terminal takes the keys
/// once it is drawn, and Escape and Enter answer the box once the command has ended.
pub fn sheet(
    bench: &Workbench,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> Option<AnyElement> {
    let screen = body(bench, this, cx)?;
    let sheet = bench.agent_setup.sheet.as_ref()?;
    let terminal = match sheet.phase {
        Phase::Running => terminal_focus(bench),
        _ => None,
    };
    let on = |run: fn(&mut Workbench, &mut Context<Workbench>)| -> dialog::Answer {
        let this = this.clone();
        Rc::new(move |_, cx| this.update(cx, run))
    };
    let yes = match &sheet.phase {
        Phase::Running | Phase::Checking => Rc::new(|_: &mut Window, _: &mut gpui_kit::App| {}),
        _ if sheet.can_run_again() => on(again),
        _ => on(close),
    };
    Some(
        dialog::floating(px(BOX_WIDTH), screen, yes, on(close))
            .keys_to(terminal)
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::{windows_sheet_startup, within, Found, Setup};
    use sikemux_agents::agent_accounts::status::AgentStatus;

    fn sample_found(kind: &str) -> Found {
        Found {
            kind: kind.to_owned(),
            label: kind.to_owned(),
            about: String::new(),
            free_models: false,
            install: Some("install".to_owned()),
            login: None,
            program: None,
            status: AgentStatus::Missing,
            version: None,
            running: Vec::new(),
            latest: None,
            updating: None,
            unlocks: Vec::new(),
        }
    }

    #[test]
    fn windows_sheet_startup_suppresses_progress_and_exits_with_status() {
        let command = "irm https://claude.ai/install.ps1 | iex";
        let script = windows_sheet_startup(command);

        let progress = script
            .find("$ProgressPreference = 'SilentlyContinue'")
            .expect("progress bar suppression must be set");
        let body = script
            .find(command)
            .expect("install command must be embedded");
        assert!(
            progress < body,
            "progress suppression must run before irm/Expand-Archive"
        );
        assert!(script.contains("$ErrorActionPreference = 'Stop'"));
        assert!(script.contains("$global:LASTEXITCODE = 0"));
        assert!(script.contains("try {\nirm https://claude.ai/install.ps1 | iex\n} catch {"));
        assert!(script.contains("[Console]::Error.WriteLine($_)"));
        assert!(script.contains("exit $LASTEXITCODE"));
        assert!(script.contains("exit 1"));
        assert!(script.ends_with("\nexit 0"));
    }

    #[test]
    fn within_returns_timeout_error_for_hanging_request() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let timed_out: Result<(), String> = runtime.block_on(within(
            std::future::pending(),
            std::future::ready(()),
            "timed out",
        ));
        assert_eq!(timed_out.unwrap_err(), "timed out");

        let answered: Result<usize, String> = runtime.block_on(within(
            std::future::ready(Ok(3)),
            std::future::pending(),
            "timed out",
        ));
        assert_eq!(answered.unwrap(), 3);
    }

    #[test]
    fn local_agents_load_independently_and_record_retryable_error_on_failure() {
        let mut setup = Setup::default();
        let gen1 = setup.begin_read(&["mac-host".to_owned()]);
        assert!(setup.checking);
        assert!(setup.load_error.is_none());

        assert!(setup.apply_local_result(gen1, Err("core offline".to_owned())));
        assert!(!setup.checking);
        assert!(setup.found.is_none());
        assert_eq!(setup.load_error.as_deref(), Some("core offline"));

        let gen2 = setup.begin_read(&["mac-host".to_owned()]);
        assert!(setup.load_error.is_none());
        assert!(setup.apply_local_result(gen2, Ok(vec![sample_found("antigravity")])));
        assert!(!setup.checking);
        assert_eq!(setup.found.as_ref().map(Vec::len), Some(1));
        assert!(setup.elsewhere.is_empty());

        // Stale answers from an earlier read are ignored.
        assert!(!setup.apply_local_result(gen1, Ok(Vec::new())));
        assert_eq!(setup.found.as_ref().map(Vec::len), Some(1));

        // A later refresh failure keeps the already loaded local agents instead of blanking them.
        let gen3 = setup.begin_read(&["mac-host".to_owned()]);
        assert!(setup.apply_local_result(gen3, Err("transient error".to_owned())));
        assert_eq!(setup.found.as_ref().map(Vec::len), Some(1));
        assert!(setup.load_error.is_none());

        // Remote host results populate elsewhere independently.
        assert!(setup.apply_remote_result(
            gen3,
            "mac-host".to_owned(),
            vec![sample_found("claude")]
        ));
        assert_eq!(setup.elsewhere.len(), 1);
        assert_eq!(setup.elsewhere[0].host, "mac-host");
    }

    #[test]
    fn remote_install_state_tracks_start_progress_failure_and_completion() {
        use crate::hosts::Place;
        use sikemux_calls::agent_updates::Updating;

        let mut setup = Setup::default();
        let host = "temple".to_owned();
        let place = Place::Account(host.clone());
        let gen = setup.begin_read(std::slice::from_ref(&host));

        let mut agy = sample_found("antigravity");
        agy.status = AgentStatus::Missing;
        let mut claude = sample_found("claude");
        claude.status = AgentStatus::Ready { account: None };
        claude.updating = Some(Updating::Running {
            said: Some("Updating Claude...".to_owned()),
        });
        assert!(setup.apply_remote_result(gen, host.clone(), vec![agy, claude]));

        // Updating an already-installed CLI does not report as an install.
        assert!(setup.installing_on(&place, "claude").is_none());
        assert!(setup.installing_on(&place, "antigravity").is_none());

        // Starting an install shows Running immediately, and stays Running across RPC Ok until
        // the next agentSetup snapshot arrives.
        setup.note_remote_install_started(host.clone(), "antigravity".to_owned());
        assert_eq!(
            setup.installing_on(&place, "antigravity"),
            Some(super::Installing::Running)
        );
        setup.note_remote_install_rpc(&host, "antigravity", Ok(()));
        assert_eq!(
            setup.installing_on(&place, "antigravity"),
            Some(super::Installing::Running)
        );

        // Live server progress takes over on the next remote snapshot.
        let mut running_agy = sample_found("antigravity");
        running_agy.status = AgentStatus::Missing;
        running_agy.updating = Some(Updating::Running {
            said: Some("Installing agy".to_owned()),
        });
        assert!(setup.apply_remote_result(gen, host.clone(), vec![running_agy]));
        assert_eq!(
            setup.installing_on(&place, "antigravity"),
            Some(super::Installing::Running)
        );
        assert_eq!(
            setup.install_detail_on(&place, "antigravity"),
            Some("Installing agy")
        );

        // Server install failure surfaces its reason.
        let mut failed_agy = sample_found("antigravity");
        failed_agy.status = AgentStatus::Missing;
        failed_agy.updating = Some(Updating::Failed {
            reason: "network unreachable".to_owned(),
        });
        assert!(setup.apply_remote_result(gen, host.clone(), vec![failed_agy]));
        assert_eq!(
            setup.installing_on(&place, "antigravity"),
            Some(super::Installing::Failed)
        );
        assert_eq!(
            setup.install_detail_on(&place, "antigravity"),
            Some("network unreachable")
        );

        // Once installed (even if signed out), installing_on clears.
        let mut installed_agy = sample_found("antigravity");
        installed_agy.status = AgentStatus::SignedOut;
        assert!(setup.apply_remote_result(gen, host.clone(), vec![installed_agy]));
        assert!(setup.installing_on(&place, "antigravity").is_none());

        // An RPC-level refusal (before server starts) is surfaced as Failed with its message.
        setup.note_remote_install_started(host.clone(), "antigravity".to_owned());
        setup.note_remote_install_rpc(&host, "antigravity", Err("owner only".to_owned()));
        assert_eq!(
            setup.installing_on(&place, "antigravity"),
            Some(super::Installing::Failed)
        );
        assert_eq!(
            setup.install_detail_on(&place, "antigravity"),
            Some("owner only")
        );
    }
}
