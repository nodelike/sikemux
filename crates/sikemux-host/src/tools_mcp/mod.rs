//! The agent's browser, workspace and plugin tools, served over MCP on stdio.
//! Sikemux itself answers them over the CLI broker socket and they act on the
//! tabs the person sees in the agent's pane. The one exception is the guide,
//! which this binary serves from what Sikemux handed it.
//!
//! An agent keeps this process across a Sikemux update, so everything a tool
//! is comes from the running Sikemux: its name, schema, method and how its
//! answer is shown. This binary's own copy is used only when Sikemux cannot be
//! reached.

mod bound;
mod family;
mod harness;
mod manifest;
mod search;
mod shrink;

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use serde_json::{json, Value};
use sikemux_process::sync::Locked;

use manifest::{Manifest, Tool};
use sikemux_core::cli::manifest::GATEWAY_CALL;
use sikemux_core::cli::protocol::{
    ADVISOR_OFFERED_METHOD, DESKTOP_CANCEL_METHOD, ORG_OFFERED_METHOD, PLUGINS_CHANGED_METHOD,
    PROJECT_OFFERED_METHOD, SETUP_OFFER, SIM_CANCEL_METHOD, SIM_OFFERED_METHOD,
    TOOLS_MANIFEST_METHOD,
};

const LATEST_PROTOCOL_VERSION: &str = "2025-11-25";
const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &[
    "2024-11-05",
    "2025-03-26",
    "2025-06-18",
    LATEST_PROTOCOL_VERSION,
];
const SETUP_GATEWAY_LISTED: &str = "setup_check is available through call. Inspect its parameters with guide tool: \"setup_check\" if needed.";
#[cfg(unix)]
const PARENT_CHECK_INTERVAL: Duration = Duration::from_secs(2);
/// Asking whether to list the simulator tools must not hold up the host's handshake for long.
const OFFER_TIMEOUT: Duration = Duration::from_secs(3);
/// Bounded IPC budget for `tools/list` when instructions are omitted (e.g. Antigravity),
/// so MCP preload stays well under the harness's 5s timeout even under heavy core load.
const FAST_LIST_TIMEOUT: Duration = Duration::from_millis(800);
/// How long to wait before asking again when Sikemux could not say whether plugins changed.
const WATCH_RETRY: Duration = Duration::from_secs(15);

pub fn run(gateway: bool, omit_instructions: bool) -> i32 {
    harness::capture_tools_token();
    let agent_id = match agent_id() {
        Ok(agent_id) => agent_id,
        Err(message) => {
            sikemux_hostkit::errln!("{message}");
            return 1;
        }
    };
    bound::init_session(&agent_id);
    watch_parent(agent_id.clone());
    let simulator = (!omit_instructions)
        .then(|| simulator_offered(&agent_id))
        .flatten();
    let advisor = (!omit_instructions)
        .then(|| advisor_offered(&agent_id))
        .flatten();
    let space_chief = (!omit_instructions)
        .then(|| space_chief_offered(&agent_id))
        .flatten();
    let org_offer = (!omit_instructions)
        .then(|| org_offer_offered(&agent_id))
        .flatten();
    let cwd = project_cwd(
        std::env::var(sikemux_process::vars::PROJECT)
            .ok()
            .as_deref(),
        std::env::current_dir().ok(),
    );
    let resources = cwd
        .as_deref()
        .is_some_and(sikemux_core::tasks::config::names_resources_near);
    let git = project_git_from_env(
        std::env::var(sikemux_process::vars::PROJECT_GIT)
            .ok()
            .as_deref(),
        cwd.as_deref(),
    );
    let session_for_close = agent_id.clone();
    serve(
        Arc::new(Offer::new(
            simulator,
            advisor,
            space_chief,
            org_offer,
            resources,
            git,
            gateway,
            omit_instructions,
        )),
        agent_id,
    );
    bound::close_session(&session_for_close);
    0
}

fn project_cwd(
    env_value: Option<&str>,
    fallback: Option<std::path::PathBuf>,
) -> Option<std::path::PathBuf> {
    env_value
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(std::path::PathBuf::from)
        .filter(|path| path.is_absolute())
        .map(|path| sikemux_process::files::real_path(&path).unwrap_or(path))
        .or(fallback)
}

fn project_git_from_env(env_value: Option<&str>, cwd: Option<&std::path::Path>) -> bool {
    match env_value.map(str::trim) {
        Some("1" | "true" | "TRUE" | "yes") => true,
        Some("0" | "false" | "FALSE" | "no") => false,
        _ => cwd.is_some_and(has_git_near),
    }
}

fn has_git_near(cwd: &std::path::Path) -> bool {
    cwd.ancestors().any(|dir| dir.join(".git").exists())
}

/// The app decides whether this agent gets the simulator tools, for chats it
/// started and chats a phone started alike, and remembers what it said.
fn simulator_offered(agent_id: &str) -> Option<bool> {
    simulator_offered_within(agent_id, OFFER_TIMEOUT)
}

fn simulator_offered_within(agent_id: &str, timeout: Duration) -> Option<bool> {
    harness::call_within(
        agent_id,
        SIM_OFFERED_METHOD,
        &json!({}),
        timeout,
        Duration::ZERO,
    )
    .ok()
    .map(|answer| answer.get("offered") == Some(&Value::Bool(true)))
}

fn advisor_offered(agent_id: &str) -> Option<bool> {
    advisor_offered_within(agent_id, OFFER_TIMEOUT)
}

fn advisor_offered_within(agent_id: &str, timeout: Duration) -> Option<bool> {
    harness::call_within(
        agent_id,
        ADVISOR_OFFERED_METHOD,
        &json!({}),
        timeout,
        Duration::ZERO,
    )
    .ok()
    .map(|answer| answer.get("offered") == Some(&Value::Bool(true)))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct OrgOffer {
    org_space_chief: bool,
    org_project_chief: bool,
}

fn org_offer_offered(agent_id: &str) -> Option<OrgOffer> {
    org_offer_offered_within(agent_id, OFFER_TIMEOUT)
}

fn org_offer_offered_within(agent_id: &str, timeout: Duration) -> Option<OrgOffer> {
    harness::call_within(
        agent_id,
        ORG_OFFERED_METHOD,
        &json!({}),
        timeout,
        Duration::ZERO,
    )
    .ok()
    .map(|answer| OrgOffer {
        org_space_chief: answer.get("orgSpaceChief") == Some(&Value::Bool(true)),
        org_project_chief: answer.get("orgProjectChief") == Some(&Value::Bool(true)),
    })
}

fn space_chief_offered(agent_id: &str) -> Option<bool> {
    space_chief_offered_within(agent_id, OFFER_TIMEOUT)
}

fn space_chief_offered_within(agent_id: &str, timeout: Duration) -> Option<bool> {
    harness::call_within(
        agent_id,
        PROJECT_OFFERED_METHOD,
        &json!({}),
        timeout,
        Duration::ZERO,
    )
    .ok()
    .map(|answer| answer.get("offered") == Some(&Value::Bool(true)))
}

fn agent_id() -> Result<String, String> {
    let value = std::env::var(sikemux_process::vars::TOOLS_AGENT_ID)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| {
            std::env::var(sikemux_process::vars::AGENT_ID)
                .ok()
                .filter(|value| !value.trim().is_empty())
        })
        .unwrap_or_default();
    validate_agent_id(&value)
}

fn validate_agent_id(value: &str) -> Result<String, String> {
    let agent_id = value.trim();
    if agent_id.is_empty() {
        return Err("Missing SIKEMUX_TOOLS_AGENT_ID; launch this MCP through Sikemux".into());
    }
    if !sikemux_core::cli::protocol::is_tool_agent_id(agent_id) {
        return Err("Invalid SIKEMUX_TOOLS_AGENT_ID".into());
    }
    Ok(agent_id.to_owned())
}

/// macOS has no way to ask for a signal when the parent dies, so this server
/// watches for the reparenting that follows instead. Without this an agent that
/// is killed rather than closed leaves its server running forever.
#[cfg(unix)]
fn watch_parent(agent_id: String) {
    // SAFETY: `getppid` takes nothing and cannot fail.
    let launcher = unsafe { libc::getppid() };
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(PARENT_CHECK_INTERVAL);
            // SAFETY: `getppid` takes nothing and cannot fail.
            if unsafe { libc::getppid() } != launcher {
                bound::close_session(&agent_id);
                std::process::exit(0);
            }
        }
    });
}

#[cfg(not(unix))]
fn watch_parent(_agent_id: String) {}

/// The tools this agent is offered: the built-in ones as the running Sikemux
/// describes them, and the ones its plugins offer. Listing and calling ask
/// Sikemux only for what it has not answered yet, without waiting for it, and
/// fall back to this binary's own tools and no plugin tools. The watcher waits
/// out a restart and asks again.
struct Offer {
    simulator: Mutex<Option<bool>>,
    advisor: Mutex<Option<bool>>,
    space_chief: Mutex<Option<bool>>,
    org_offer: Mutex<Option<OrgOffer>>,
    /// The agent's project names things only one agent uses at a time.
    resources: bool,
    /// The agent's workspace is inside a Git repository.
    git: bool,
    gateway: bool,
    omit_instructions: bool,
    built: Mutex<Arc<Manifest>>,
    served: Mutex<Option<Arc<Manifest>>>,
    plugins: Mutex<Option<Arc<Vec<Tool>>>>,
    /// What the agent was last given by `tools/list`.
    given: Mutex<Option<Vec<Value>>>,
    /// The agent read the guide's setup topic, so the setup tools are listed for it.
    setup: AtomicBool,
    /// The guide as the agent was last told it reads, once the app served one.
    told_guide: Mutex<Option<String>>,
    /// Parts of the guide that changed since, to tell the agent with its
    /// next tool answer: `None` for the opening, else a topic.
    guide_news: Mutex<Vec<Option<String>>>,
}

impl Offer {
    #[allow(clippy::too_many_arguments)]
    fn new(
        simulator: Option<bool>,
        advisor: Option<bool>,
        space_chief: Option<bool>,
        org_offer: Option<OrgOffer>,
        resources: bool,
        git: bool,
        gateway: bool,
        omit_instructions: bool,
    ) -> Self {
        let org = org_offer.unwrap_or_default();
        let built = Manifest::load()
            .with_resources(resources)
            .with_git(git)
            .with_advisor(advisor.unwrap_or(false))
            .with_space_chief(space_chief.unwrap_or(false))
            .with_org_space_chief(org.org_space_chief)
            .with_org_project_chief(org.org_project_chief)
            .offering(simulator.unwrap_or(false));
        Self {
            simulator: Mutex::new(simulator),
            advisor: Mutex::new(advisor),
            space_chief: Mutex::new(space_chief),
            org_offer: Mutex::new(org_offer),
            resources,
            git,
            gateway,
            omit_instructions,
            told_guide: Mutex::default(),
            built: Mutex::new(Arc::new(built)),
            served: Mutex::default(),
            plugins: Mutex::default(),
            given: Mutex::default(),
            setup: AtomicBool::new(false),
            guide_news: Mutex::default(),
        }
    }

    fn rebuild_built(&self) {
        let mut built_slot = self.built.locked();
        let simulator = self.simulator.locked().unwrap_or(false);
        let advisor = self.advisor.locked().unwrap_or(false);
        let space_chief = self.space_chief.locked().unwrap_or(false);
        let org = self.org_offer.locked().unwrap_or_default();
        let built = Manifest::load()
            .with_resources(self.resources)
            .with_git(self.git)
            .with_advisor(advisor)
            .with_space_chief(space_chief)
            .with_org_space_chief(org.org_space_chief)
            .with_org_project_chief(org.org_project_chief)
            .offering(simulator);
        *built_slot = Arc::new(built);
        *self.served.locked() = None;
    }

    fn resolve_simulator_slot(&self, check: &dyn Fn() -> Option<bool>) -> (bool, bool) {
        if let Some(offered) = *self.simulator.locked() {
            return (offered, false);
        }
        let Some(offered) = check() else {
            return (false, false);
        };
        let mut slot = self.simulator.locked();
        if let Some(existing) = *slot {
            return (existing, false);
        }
        *slot = Some(offered);
        (offered, offered)
    }

    #[cfg(test)]
    fn resolve_simulator(&self, check: &dyn Fn() -> Option<bool>) -> bool {
        let (offered, changed) = self.resolve_simulator_slot(check);
        if changed {
            self.rebuild_built();
        }
        offered
    }

    fn resolve_advisor_slot(&self, check: &dyn Fn() -> Option<bool>) -> (bool, bool) {
        if let Some(offered) = *self.advisor.locked() {
            return (offered, false);
        }
        let Some(offered) = check() else {
            return (false, false);
        };
        let mut slot = self.advisor.locked();
        if let Some(existing) = *slot {
            return (existing, false);
        }
        *slot = Some(offered);
        (offered, offered)
    }

    #[cfg(test)]
    fn resolve_advisor(&self, check: &dyn Fn() -> Option<bool>) -> bool {
        let (offered, changed) = self.resolve_advisor_slot(check);
        if changed {
            self.rebuild_built();
        }
        offered
    }

    fn resolve_space_chief_slot(&self, check: &dyn Fn() -> Option<bool>) -> (bool, bool) {
        if let Some(offered) = *self.space_chief.locked() {
            return (offered, false);
        }
        let Some(offered) = check() else {
            return (false, false);
        };
        let mut slot = self.space_chief.locked();
        if let Some(existing) = *slot {
            return (existing, false);
        }
        *slot = Some(offered);
        (offered, offered)
    }

    #[cfg(test)]
    fn resolve_space_chief(&self, check: &dyn Fn() -> Option<bool>) -> bool {
        let (offered, changed) = self.resolve_space_chief_slot(check);
        if changed {
            self.rebuild_built();
        }
        offered
    }

    fn resolve_org_offer_slot(&self, check: &dyn Fn() -> Option<OrgOffer>) -> (OrgOffer, bool) {
        if let Some(offered) = *self.org_offer.locked() {
            return (offered, false);
        }
        let Some(offered) = check() else {
            return (OrgOffer::default(), false);
        };
        let mut slot = self.org_offer.locked();
        if let Some(existing) = *slot {
            return (existing, false);
        }
        *slot = Some(offered);
        let changed = offered.org_space_chief || offered.org_project_chief;
        (offered, changed)
    }

    #[cfg(test)]
    fn resolve_org_offer(&self, check: &dyn Fn() -> Option<OrgOffer>) -> OrgOffer {
        let (offered, changed) = self.resolve_org_offer_slot(check);
        if changed {
            self.rebuild_built();
        }
        offered
    }

    fn resolve_all_offers(&self, relays: &Relays, fast: bool) {
        let any_changed = std::thread::scope(|scope| {
            let sim = scope.spawn(|| {
                if fast {
                    self.resolve_simulator_slot(&*relays.simulator_fast).1
                } else {
                    self.resolve_simulator_slot(&*relays.simulator).1
                }
            });
            let adv = scope.spawn(|| {
                if fast {
                    self.resolve_advisor_slot(&*relays.advisor_fast).1
                } else {
                    self.resolve_advisor_slot(&*relays.advisor).1
                }
            });
            let sc = scope.spawn(|| {
                if fast {
                    self.resolve_space_chief_slot(&*relays.space_chief_fast).1
                } else {
                    self.resolve_space_chief_slot(&*relays.space_chief).1
                }
            });
            let org = scope.spawn(|| {
                if fast {
                    self.resolve_org_offer_slot(&*relays.org_offer_fast).1
                } else {
                    self.resolve_org_offer_slot(&*relays.org_offer).1
                }
            });
            sim.join().unwrap_or(false)
                || adv.join().unwrap_or(false)
                || sc.join().unwrap_or(false)
                || org.join().unwrap_or(false)
        });
        if any_changed {
            self.rebuild_built();
        }
    }

    #[cfg(test)]
    fn with(manifest: Manifest, plugins: Option<Vec<Tool>>) -> Self {
        Self::with_mode(manifest, plugins, false)
    }

    #[cfg(test)]
    fn with_gateway(manifest: Manifest, plugins: Option<Vec<Tool>>) -> Self {
        Self::with_mode(manifest, plugins, true)
    }

    #[cfg(test)]
    fn with_mode(manifest: Manifest, plugins: Option<Vec<Tool>>, gateway: bool) -> Self {
        Self {
            simulator: Mutex::new(Some(true)),
            advisor: Mutex::new(Some(false)),
            space_chief: Mutex::new(Some(false)),
            org_offer: Mutex::new(Some(OrgOffer::default())),
            resources: false,
            git: true,
            gateway,
            omit_instructions: false,
            built: Mutex::new(Arc::new(Manifest::load())),
            told_guide: Mutex::new(Some(manifest.guide_source().to_owned())),
            served: Mutex::new(Some(Arc::new(manifest))),
            plugins: Mutex::new(plugins.map(Arc::new)),
            given: Mutex::default(),
            setup: AtomicBool::new(false),
            guide_news: Mutex::default(),
        }
    }

    fn built_in(&self, relay: &Relay<'_>) -> Arc<Manifest> {
        held(&self.served)
            .or_else(|| Some(self.hold(self.ask_manifest(relay)?)))
            .unwrap_or_else(|| Arc::clone(&self.built.locked()))
    }

    fn plugin_tools(&self, relay: &Relay<'_>) -> Arc<Vec<Tool>> {
        held(&self.plugins)
            .or_else(|| Some(keep(&self.plugins, self.ask_plugins(relay)?)))
            .unwrap_or_default()
    }

    fn ask_manifest(&self, relay: &Relay<'_>) -> Option<Manifest> {
        let answer = relay(TOOLS_MANIFEST_METHOD, &json!({})).ok()?;
        let simulator = self.simulator.locked().unwrap_or(false);
        let advisor = self.advisor.locked().unwrap_or(false);
        let space_chief = self.space_chief.locked().unwrap_or(false);
        let org = self.org_offer.locked().unwrap_or_default();
        let served = Manifest::served(&answer)?
            .with_resources(self.resources)
            .with_git(self.git)
            .with_advisor(advisor)
            .with_space_chief(space_chief)
            .with_org_space_chief(org.org_space_chief)
            .with_org_project_chief(org.org_project_chief);
        Some(served.offering(simulator))
    }

    /// Holds what the app serves, noting the parts of its guide that changed
    /// since the agent was last told.
    fn hold(&self, manifest: Manifest) -> Arc<Manifest> {
        let mut told = self.told_guide.locked();
        let changed = told
            .as_deref()
            .map(|told| manifest.guide_changes(told))
            .unwrap_or_default();
        if told.is_none() || !changed.is_empty() {
            *told = Some(manifest.guide_source().to_owned());
            let mut news = self.guide_news.locked();
            for part in changed {
                if !news.contains(&part) {
                    news.push(part);
                }
            }
        }
        drop(told);
        keep(&self.served, manifest)
    }

    /// Tells the agent once which parts of the guide to read again.
    fn take_guide_news(&self) -> Option<String> {
        let news = std::mem::take(&mut *self.guide_news.locked());
        if news.is_empty() {
            return None;
        }
        let topics: Vec<&str> = news.iter().flatten().map(String::as_str).collect();
        let mut parts = Vec::new();
        if news.iter().any(Option::is_none) {
            parts.push("its opening".to_owned());
        }
        match topics.as_slice() {
            [] => {}
            [topic] => parts.push(format!("the {topic} topic")),
            [rest @ .., last] => parts.push(format!("the {} and {last} topics", rest.join(", "))),
        }
        Some(format!(
            "Sikemux was updated since you started and its {guide} changed: read {} again with {guide}.",
            parts.join(" and "),
            guide = self.manifest().guide_name(),
        ))
    }

    fn ask_plugins(&self, relay: &Relay<'_>) -> Option<Vec<Tool>> {
        relay("plugins.tools", &json!({})).ok().map(plugin_tools)
    }

    /// Asks the app again for everything, keeping what it could not answer.
    /// Answers whether the agent should list its tools again, and whether
    /// the built-in tools came from the app.
    fn refresh(&self, relay: &Relay<'_>) -> (bool, bool) {
        let manifest = self.ask_manifest(relay);
        let served = manifest.is_some();
        if let Some(manifest) = manifest {
            self.hold(manifest);
        }
        if let Some(tools) = self.ask_plugins(relay) {
            keep(&self.plugins, tools);
        }
        let mut given = self.given.locked();
        let Some(before) = given.as_ref() else {
            return (false, served);
        };
        let now = self.declarations();
        let changed = *before != now;
        *given = Some(now);
        (changed, served)
    }

    fn declarations(&self) -> Vec<Value> {
        if self.gateway {
            return self.manifest().gateway_declarations();
        }
        declarations(
            &self.manifest(),
            &held(&self.plugins).unwrap_or_default(),
            self.setup.load(Ordering::Relaxed),
        )
    }

    fn manifest(&self) -> Arc<Manifest> {
        held(&self.served).unwrap_or_else(|| Arc::clone(&self.built.locked()))
    }
}

fn held<T>(slot: &Mutex<Option<Arc<T>>>) -> Option<Arc<T>> {
    slot.locked().clone()
}

fn keep<T>(slot: &Mutex<Option<Arc<T>>>, value: T) -> Arc<T> {
    let value = Arc::new(value);
    *slot.locked() = Some(Arc::clone(&value));
    value
}

/// A plugin tool this server cannot read is left out; the rest are still
/// offered.
fn plugin_tools(answer: Value) -> Vec<Tool> {
    let Value::Array(offered) = answer else {
        return Vec::new();
    };
    offered
        .into_iter()
        .filter_map(|tool| serde_json::from_value::<Tool>(tool).ok())
        .collect()
}

fn declarations(manifest: &Manifest, plugins: &[Tool], setup: bool) -> Vec<Value> {
    manifest.declarations(plugins, setup)
}

/// One request to the app: a harness method and its params.
type Relay<'a> = dyn Fn(&str, &Value) -> Result<Value, String> + Send + Sync + 'a;

/// A tool call waits for Sikemux to come back from a restart. Anything that
/// has an answer without Sikemux, such as listing tools, asks only once.
struct Relays {
    patient: Box<Relay<'static>>,
    quick: Box<Relay<'static>>,
    list_quick: Box<Relay<'static>>,
    simulator: Box<dyn Fn() -> Option<bool> + Send + Sync>,
    simulator_fast: Box<dyn Fn() -> Option<bool> + Send + Sync>,
    advisor: Box<dyn Fn() -> Option<bool> + Send + Sync>,
    advisor_fast: Box<dyn Fn() -> Option<bool> + Send + Sync>,
    space_chief: Box<dyn Fn() -> Option<bool> + Send + Sync>,
    space_chief_fast: Box<dyn Fn() -> Option<bool> + Send + Sync>,
    org_offer: Box<dyn Fn() -> Option<OrgOffer> + Send + Sync>,
    org_offer_fast: Box<dyn Fn() -> Option<OrgOffer> + Send + Sync>,
}

impl Relays {
    fn new(agent_id: String) -> Self {
        let quick_id = agent_id.clone();
        let list_id = agent_id.clone();
        let sim_id = agent_id.clone();
        let sim_fast_id = agent_id.clone();
        let advisor_id = agent_id.clone();
        let advisor_fast_id = agent_id.clone();
        let space_chief_id = agent_id.clone();
        let space_chief_fast_id = agent_id.clone();
        let org_offer_id = agent_id.clone();
        let org_offer_fast_id = agent_id.clone();
        Self {
            patient: Box::new(move |method: &str, params: &Value| {
                harness::call(&agent_id, method, params)
            }),
            quick: Box::new(move |method: &str, params: &Value| {
                harness::call_within(
                    &quick_id,
                    method,
                    params,
                    harness::TOOLS_REPLY_TIMEOUT,
                    Duration::ZERO,
                )
            }),
            list_quick: Box::new(move |method: &str, params: &Value| {
                harness::call_within(&list_id, method, params, FAST_LIST_TIMEOUT, Duration::ZERO)
            }),
            simulator: Box::new(move || simulator_offered(&sim_id)),
            simulator_fast: Box::new(move || {
                simulator_offered_within(&sim_fast_id, FAST_LIST_TIMEOUT)
            }),
            advisor: Box::new(move || advisor_offered(&advisor_id)),
            advisor_fast: Box::new(move || {
                advisor_offered_within(&advisor_fast_id, FAST_LIST_TIMEOUT)
            }),
            space_chief: Box::new(move || space_chief_offered(&space_chief_id)),
            space_chief_fast: Box::new(move || {
                space_chief_offered_within(&space_chief_fast_id, FAST_LIST_TIMEOUT)
            }),
            org_offer: Box::new(move || org_offer_offered(&org_offer_id)),
            org_offer_fast: Box::new(move || {
                org_offer_offered_within(&org_offer_fast_id, FAST_LIST_TIMEOUT)
            }),
        }
    }
}

/// Newline-delimited JSON-RPC, the framing every MCP stdio client speaks. The
/// loop ends when the host closes the pipe.
fn serve(offer: Arc<Offer>, agent_id: String) {
    let initialized = Arc::new(AtomicBool::new(false));
    let relays = Arc::new(Relays::new(agent_id));
    let calls = Arc::new(Calls::default());
    let tab_turns = Arc::new(TabTurns::default());
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            sikemux_hostkit::errln!("sikemux-tools-mcp: ignoring a line that is not JSON-RPC");
            continue;
        };
        let Some(method) = message.get("method").and_then(Value::as_str) else {
            continue;
        };
        let params = message.get("params").cloned().unwrap_or_else(|| json!({}));
        let Some(id) = message.get("id").filter(|id| !id.is_null()).cloned() else {
            match method {
                "notifications/initialized" => {
                    if !initialized.swap(true, Ordering::AcqRel) {
                        let (offer, relays) = (Arc::clone(&offer), Arc::clone(&relays));
                        std::thread::spawn(move || {
                            offer.resolve_all_offers(&relays, false);
                            watch(&offer, &*relays.patient, &*relays.quick);
                        });
                    }
                }
                "notifications/cancelled" => {
                    if let Some(name) = params.get("requestId").and_then(|id| calls.cancel(id)) {
                        if name.starts_with("sim_") {
                            let relays = Arc::clone(&relays);
                            std::thread::spawn(move || {
                                (relays.quick)(SIM_CANCEL_METHOD, &json!({}))
                            });
                        } else if name == "desktop" || name.starts_with("desktop_") {
                            let relays = Arc::clone(&relays);
                            std::thread::spawn(move || {
                                (relays.quick)(DESKTOP_CANCEL_METHOD, &json!({}))
                            });
                        }
                    }
                }
                _ => {}
            }
            continue;
        };
        match route(
            &offer.manifest(),
            offer.gateway,
            offer.omit_instructions,
            initialized.load(Ordering::Acquire),
            id,
            method,
            params,
        ) {
            Route::Answer(answer) => emit(&answer),
            Route::List { id } => {
                let (offer, relays) = (Arc::clone(&offer), Arc::clone(&relays));
                std::thread::spawn(move || {
                    let tools = if offer.omit_instructions && !offer.gateway {
                        offer.resolve_all_offers(&relays, true);
                        list(&offer, &*relays.list_quick)
                    } else {
                        list(&offer, &*relays.quick)
                    };
                    emit(&reply(id, json!({ "tools": tools })));
                });
            }
            Route::Call {
                id,
                name,
                arguments,
            } => {
                let (offer, relays, calls) =
                    (Arc::clone(&offer), Arc::clone(&relays), Arc::clone(&calls));
                let manifest = offer.manifest();
                let (track_name, track_args) = if name == GATEWAY_CALL {
                    gateway_target(&arguments)
                        .map(|(inner, args)| (inner, std::borrow::Cow::Owned(args)))
                        .unwrap_or((name.as_str(), std::borrow::Cow::Borrowed(&arguments)))
                } else {
                    (name.as_str(), std::borrow::Cow::Borrowed(&arguments))
                };
                let member = manifest.member(track_name, &track_args);
                calls.start(&id, member.map_or(track_name, |tool| tool.name.as_str()));
                let ticket = member
                    .and_then(|tool| tab_lock_key(&tool.method, &track_args))
                    .map(|key| tab_turns.take(&key));
                // A call waits on the app, so it runs off the read loop; a host
                // that pipelines a ping behind a navigation still gets answered.
                std::thread::spawn(move || {
                    let _turn = ticket.as_ref().map(|(turns, ticket)| turns.wait(*ticket));
                    if calls.cancelled(&id) {
                        calls.finish(&id);
                        return;
                    }
                    let mut answer = call_by_deadline(Arc::clone(&offer), relays, name, arguments);
                    if calls.finish(&id) {
                        if let Some(blocks) =
                            answer.get_mut("content").and_then(Value::as_array_mut)
                        {
                            if let Some(news) = offer.take_guide_news() {
                                blocks.push(text(&news));
                            }
                        }
                        emit(&reply(id, answer));
                    }
                });
            }
        }
    }
}

/// Watches for Sikemux restarts and plugin updates so the guide and gateway tools stay fresh.
/// Tool list changes for non-gateway chats are never pushed mid-session, since emitting
/// `notifications/tools/list_changed` invalidates the prompt cache at byte 0.
fn watch(offer: &Offer, patient: &Relay<'_>, quick: &Relay<'_>) {
    let mut seen: Option<u64> = None;
    let mut instance = None;
    loop {
        let now = harness::instance();
        if now != instance {
            seen = None;
            let (_, served) = offer.refresh(patient);
            if served {
                instance = now;
            }
        }
        match next_plugin_change(offer, quick, seen) {
            Ok((version, _)) => {
                seen = Some(version);
            }
            Err(_) => std::thread::sleep(WATCH_RETRY),
        }
    }
}

/// Waits for plugins to change after the `seen`th change, then asks for the
/// tools again. Answers with the change it got to, and whether the tools differ.
/// Without a change seen yet there is nothing to compare, since the tools were
/// asked for when this Sikemux was first seen.
fn next_plugin_change(
    offer: &Offer,
    relay: &Relay<'_>,
    seen: Option<u64>,
) -> Result<(u64, bool), String> {
    let version = relay(PLUGINS_CHANGED_METHOD, &json!({ "seen": seen }))?
        .get("version")
        .and_then(Value::as_u64)
        .ok_or("Sikemux did not say how many times plugins changed")?;
    if seen.is_none_or(|seen| seen == version) {
        return Ok((version, false));
    }
    Ok((version, offer.refresh(relay).0))
}

/// Tool calls still running, by request id. A call the host cancelled is
/// not answered, as MCP asks.
#[derive(Default)]
struct Calls(Mutex<HashMap<String, (String, bool)>>);

impl Calls {
    fn start(&self, id: &Value, name: &str) {
        self.0
            .locked()
            .insert(id.to_string(), (name.to_owned(), false));
    }

    /// Marks the call cancelled, and names its tool.
    fn cancel(&self, id: &Value) -> Option<String> {
        let mut calls = self.0.locked();
        let (name, cancelled) = calls.get_mut(&id.to_string())?;
        *cancelled = true;
        Some(name.clone())
    }

    fn cancelled(&self, id: &Value) -> bool {
        self.0
            .locked()
            .get(&id.to_string())
            .is_some_and(|(_, cancelled)| *cancelled)
    }

    /// Whether the finished call should still be answered.
    fn finish(&self, id: &Value) -> bool {
        self.0
            .locked()
            .remove(&id.to_string())
            .is_none_or(|(_, cancelled)| !cancelled)
    }
}

/// Browser calls targeting the same tab run one at a time in the order the agent sent them,
/// while calls targeting different `tabId`s or opening new tabs run in parallel.
fn acts_on_tab(method: &str) -> bool {
    method.starts_with("browser.") && method != "browser.page"
}

fn tab_lock_key(method: &str, args: &Value) -> Option<String> {
    if !acts_on_tab(method) {
        return None;
    }
    if let Some(tab_id) = args
        .get("tabId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
    {
        return Some(format!("tab:{tab_id}"));
    }
    if method == "browser.navigate" && args.get("newTab").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    if method == "browser.drive" {
        return None;
    }
    if method == "browser.pdf"
        && args
            .get("path")
            .and_then(Value::as_str)
            .is_some_and(|p| !p.trim().is_empty())
    {
        return None;
    }
    Some("active".to_owned())
}

#[derive(Default)]
struct TabTurns(Mutex<HashMap<String, Arc<Turns>>>);

impl TabTurns {
    fn take(&self, key: &str) -> (Arc<Turns>, u64) {
        let mut map = self.0.locked();
        map.retain(|existing, turns| existing == key || !turns.idle());
        let turns = Arc::clone(map.entry(key.to_owned()).or_default());
        let ticket = turns.take();
        (turns, ticket)
    }
}

#[derive(Default)]
struct Turns {
    /// The next ticket to hand out, and the ticket whose turn it is.
    order: Mutex<(u64, u64)>,
    turn: Condvar,
}

impl Turns {
    fn idle(&self) -> bool {
        let order = self.order.locked();
        order.0 == order.1
    }

    fn take(&self) -> u64 {
        let mut order = self.order.locked();
        order.0 += 1;
        order.0 - 1
    }

    fn wait(&self, ticket: u64) -> Turn<'_> {
        let mut order = self.order.locked();
        while order.1 != ticket {
            order = self
                .turn
                .wait(order)
                .unwrap_or_else(PoisonError::into_inner);
        }
        Turn(self)
    }
}

struct Turn<'a>(&'a Turns);

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        self.0.order.locked().1 += 1;
        self.0.turn.notify_all();
    }
}

enum Route {
    Answer(Value),
    List {
        id: Value,
    },
    Call {
        id: Value,
        name: String,
        arguments: Value,
    },
}

fn route(
    manifest: &Manifest,
    gateway: bool,
    omit_instructions: bool,
    initialized: bool,
    id: Value,
    method: &str,
    params: Value,
) -> Route {
    if method == "initialize" {
        return Route::Answer(reply(
            id,
            initialize(manifest, gateway, omit_instructions, &params),
        ));
    }
    if !initialized {
        return Route::Answer(failure(
            id,
            -32602,
            "Invalid request parameters",
            Some(Value::String(String::new())),
        ));
    }
    match method {
        "ping" => Route::Answer(reply(id, json!({}))),
        "tools/list" => Route::List { id },
        "tools/call" => match params.get("name").and_then(Value::as_str) {
            Some(name) => Route::Call {
                id,
                name: name.to_owned(),
                arguments: params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({})),
            },
            None => Route::Answer(failure(id, -32602, "Invalid request parameters", None)),
        },
        _ => Route::Answer(failure(id, -32601, "Method not found", None)),
    }
}

fn initialize(
    manifest: &Manifest,
    gateway: bool,
    omit_instructions: bool,
    params: &Value,
) -> Value {
    let requested = params
        .get("protocolVersion")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let version = if SUPPORTED_PROTOCOL_VERSIONS.contains(&requested) {
        requested
    } else {
        LATEST_PROTOCOL_VERSION
    };
    let mut result = json!({
        "protocolVersion": version,
        "capabilities": { "experimental": {}, "tools": { "listChanged": true } },
        "serverInfo": { "name": "sikemux-tools", "version": env!("CARGO_PKG_VERSION") },
    });
    if !omit_instructions {
        let instructions = if gateway {
            manifest.gateway_instructions(&[], false)
        } else {
            manifest.instructions()
        };
        if let Some(fields) = result.as_object_mut() {
            fields.insert("instructions".into(), json!(instructions));
        }
    }
    result
}

fn list(offer: &Offer, relay: &Relay<'_>) -> Vec<Value> {
    if offer.gateway {
        let tools = offer.manifest().gateway_declarations();
        *offer.given.locked() = Some(tools.clone());
        return tools;
    }
    let manifest = if offer.omit_instructions {
        offer.manifest()
    } else {
        offer.built_in(relay)
    };
    let plugins = offer.plugin_tools(relay);
    let tools = declarations(&manifest, &plugins, offer.setup.load(Ordering::Relaxed));
    *offer.given.locked() = Some(tools.clone());
    tools
}

fn parse_gateway_args(raw: Option<&Value>) -> Option<Value> {
    match raw {
        None | Some(Value::Null) => Some(json!({})),
        Some(value) if value.is_object() => Some(value.clone()),
        Some(Value::String(text)) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                Some(json!({}))
            } else {
                serde_json::from_str::<Value>(trimmed)
                    .ok()
                    .filter(Value::is_object)
            }
        }
        Some(_) => None,
    }
}

fn gateway_target(arguments: &Value) -> Option<(&str, Value)> {
    let object = arguments.as_object()?;
    let inner_name = object.get("name")?.as_str()?.trim();
    if inner_name.is_empty() || inner_name == GATEWAY_CALL {
        return None;
    }
    let inner_args = parse_gateway_args(object.get("arguments"))?;
    Some((inner_name, inner_args))
}

/// `quick` asks for the tools, `patient` makes the call.
/// The longest a call may take while Sikemux answers: two tries, each waiting out a restart,
/// and the wait for the new Sikemux between them, with a margin.
const CALL_DEADLINE: Duration = Duration::from_secs(
    2 * (harness::TOOLS_REPLY_TIMEOUT.as_secs() + harness::RESTART_WAIT.as_secs())
        + harness::RESTART_WAIT.as_secs()
        + 15,
);

/// As [`call`], answering that Sikemux never did once [`CALL_DEADLINE`] passes, so a call stuck
/// on the way neither holds the agent nor the tab calls queued behind it.
fn call_by_deadline(
    offer: Arc<Offer>,
    relays: Arc<Relays>,
    name: String,
    arguments: Value,
) -> Value {
    let label = if name == GATEWAY_CALL {
        gateway_target(&arguments)
            .map(|(inner, _)| inner.to_owned())
            .unwrap_or_else(|| name.clone())
    } else {
        name.clone()
    };
    let (answer, answered) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        offer.resolve_all_offers(&relays, false);
        let _ = answer.send(call(
            &offer,
            &*relays.quick,
            &*relays.patient,
            &name,
            &arguments,
        ));
    });
    answered.recv_timeout(CALL_DEADLINE).unwrap_or_else(|_| {
        content(
            vec![text(&format!(
                "Sikemux did not answer {label} within {} s, so the call was given up; it may still have happened, so check before trying it again",
                CALL_DEADLINE.as_secs()
            ))],
            true,
        )
    })
}

fn call(
    offer: &Offer,
    quick: &Relay<'_>,
    patient: &Relay<'_>,
    name: &str,
    arguments: &Value,
) -> Value {
    if offer.gateway || name == GATEWAY_CALL {
        return call_gateway(offer, quick, patient, name, arguments);
    }
    if name == offer.manifest().guide_name() {
        let has_lookup = arguments.as_object().is_some_and(|obj| {
            ["tool", "connector", "query"].iter().any(|key| {
                obj.get(*key)
                    .and_then(Value::as_str)
                    .is_some_and(|val| !val.trim().is_empty())
            })
        });
        if has_lookup {
            return call_gateway(offer, quick, patient, name, arguments);
        }
        let topic = arguments.get("topic").and_then(Value::as_str);
        return match offer.manifest().guide_text(topic) {
            Ok(guide) if topic == Some(SETUP_OFFER) => {
                offer.setup.swap(true, Ordering::Relaxed);
                content(vec![text(&bound::bounded_text(guide))], false)
            }
            Ok(guide) => content(vec![text(&bound::bounded_text(guide))], false),
            Err(message) => invalid(&message),
        };
    }
    let manifest = offer.built_in(quick);
    let plugins = offer.plugin_tools(quick);
    let setup = offer.setup.load(Ordering::Relaxed);
    dispatch_tool(&manifest, &plugins, patient, name, arguments, false, setup)
}

fn call_gateway(
    offer: &Offer,
    quick: &Relay<'_>,
    patient: &Relay<'_>,
    name: &str,
    arguments: &Value,
) -> Value {
    let guide_name = offer.manifest().guide_name().to_owned();
    if name == guide_name {
        let Some(object) = arguments.as_object() else {
            return invalid(&format!(
                "{guide_name} arguments must be an object with optional 'topic', 'tool', 'connector', or 'query'"
            ));
        };
        let unexpected: Vec<&str> = object
            .keys()
            .map(String::as_str)
            .filter(|key| !matches!(*key, "topic" | "tool" | "connector" | "query"))
            .collect();
        if !unexpected.is_empty() {
            return invalid(&format!(
                "{guide_name} only accepts 'topic', 'tool', 'connector', or 'query' (unexpected: {})",
                unexpected.join(", ")
            ));
        }
        let tool = match object.get("tool") {
            None | Some(Value::Null) => None,
            Some(Value::String(tool)) if !tool.trim().is_empty() => Some(tool.trim()),
            Some(_) => return invalid("'tool' must be a non-empty tool name"),
        };
        let topic = match object.get("topic") {
            None | Some(Value::Null) => None,
            Some(Value::String(topic)) => Some(topic.as_str()),
            Some(_) => return invalid("'topic' must be a string"),
        };
        let connector = match object.get("connector") {
            None | Some(Value::Null) => None,
            Some(Value::String(c)) if !c.trim().is_empty() => Some(c.trim()),
            Some(_) => return invalid("'connector' must be a non-empty connector name"),
        };
        let query = match object.get("query") {
            None | Some(Value::Null) => None,
            Some(Value::String(q)) if !q.trim().is_empty() => Some(q.trim()),
            Some(_) => return invalid("'query' must be a non-empty search string"),
        };
        let mode_count = usize::from(tool.is_some())
            + usize::from(topic.is_some())
            + usize::from(connector.is_some())
            + usize::from(query.is_some());
        if mode_count > 1 {
            return invalid(&format!(
                "Pass at most one of 'topic', 'tool', 'connector', or 'query' to {guide_name}"
            ));
        }
        let manifest = offer.built_in(quick);
        let plugins = offer.plugin_tools(quick);
        let setup = offer.setup.load(Ordering::Relaxed);
        if let Some(tool_name) = tool {
            return match manifest.tool_schema_text(&plugins, setup, tool_name) {
                Ok(schema) => content(vec![text(&bound::bounded_text(&schema))], false),
                Err(message) => content(vec![text(&bound::bounded_text(&message))], true),
            };
        }
        if let Some(connector_name) = connector {
            return match manifest.connector_schema_text(&plugins, connector_name) {
                Ok(schema) => content(vec![text(&bound::bounded_text(&schema))], false),
                Err(message) => content(vec![text(&bound::bounded_text(&message))], true),
            };
        }
        if let Some(search_query) = query {
            let results = manifest.search_tools_text(&plugins, search_query);
            return content(vec![text(&bound::bounded_text(&results))], false);
        }
        return match manifest.guide_text(topic) {
            Ok(guide) if topic == Some(SETUP_OFFER) => {
                offer.setup.swap(true, Ordering::Relaxed);
                content(
                    vec![
                        text(&bound::bounded_text(guide)),
                        text(SETUP_GATEWAY_LISTED),
                    ],
                    false,
                )
            }
            Ok(guide) if topic.is_none() => {
                let summary = manifest.offered_summary(&plugins, setup);
                let mut blocks = vec![text(&bound::bounded_text(guide))];
                if !summary.is_empty() {
                    let listed =
                        format!("Available Sikemux tools (invoke via {GATEWAY_CALL}):\n{summary}");
                    blocks.push(text(&bound::bounded_text(&listed)));
                }
                content(blocks, false)
            }
            Ok(guide) => content(vec![text(&bound::bounded_text(guide))], false),
            Err(message) => invalid(&message),
        };
    }
    if name != GATEWAY_CALL {
        return content(
            vec![text(&format!(
                "Call Sikemux tools through '{GATEWAY_CALL}' or inspect them with '{guide_name}'."
            ))],
            true,
        );
    }
    let Some(object) = arguments.as_object() else {
        return invalid(&format!(
            "{GATEWAY_CALL} arguments must be an object with 'name' and optional 'arguments' object. Call {guide_name} with no arguments to list available tools."
        ));
    };
    let unexpected: Vec<&str> = object
        .keys()
        .map(String::as_str)
        .filter(|key| !matches!(*key, "name" | "arguments"))
        .collect();
    if !unexpected.is_empty() {
        return invalid(&format!(
            "{GATEWAY_CALL} only accepts 'name' and 'arguments' (unexpected: {}). Put tool parameters inside 'arguments', or call {guide_name} with tool: \"<name>\".",
            unexpected.join(", ")
        ));
    }
    let Some(inner_name) = object
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
    else {
        return invalid(&format!(
            "'name' must be a non-empty Sikemux tool name. Call {guide_name} with no arguments to list available tools."
        ));
    };
    let inner_name = manifest::strip_mcp_prefix(inner_name);
    if inner_name == GATEWAY_CALL {
        return content(
            vec![text(&format!(
                "Cannot nest '{GATEWAY_CALL}' inside '{GATEWAY_CALL}'. Pass a Sikemux tool name; call {guide_name} with no arguments to list available tools."
            ))],
            true,
        );
    }
    let Some(mut inner_args) = parse_gateway_args(object.get("arguments")) else {
        return invalid(&format!(
            "'arguments' must be a JSON object. Call {guide_name} with tool: \"{inner_name}\" to see its parameters."
        ));
    };
    if inner_name == guide_name {
        return call_gateway(offer, quick, patient, &guide_name, &inner_args);
    }
    let manifest = offer.built_in(quick);
    let plugins = offer.plugin_tools(quick);
    let setup = offer.setup.load(Ordering::Relaxed);
    let target_name = if manifest.is_offered(&plugins, setup, inner_name) {
        if let Some(inferred) = manifest.infer_family_action(&plugins, inner_name, &inner_args) {
            if let Some(fields) = inner_args.as_object_mut() {
                fields.entry("action".to_owned()).or_insert(json!(inferred));
            }
        }
        inner_name.to_owned()
    } else if let Some((family, action)) = manifest.family_hint(&plugins, setup, inner_name) {
        if let Some(fields) = inner_args.as_object_mut() {
            fields.entry("action".to_owned()).or_insert(json!(action));
        }
        family
    } else {
        let message = format!(
            "Tool '{inner_name}' is not available here. Call {guide_name} with no arguments to list available tools, or {guide_name} with tool: \"<name>\" for its parameters."
        );
        return content(vec![text(&message)], true);
    };
    dispatch_tool(
        &manifest,
        &plugins,
        patient,
        &target_name,
        &inner_args,
        true,
        setup,
    )
}

fn dispatch_tool(
    manifest: &Manifest,
    plugins: &[Tool],
    patient: &Relay<'_>,
    name: &str,
    arguments: &Value,
    inline_schema: bool,
    setup: bool,
) -> Value {
    let name = manifest::strip_mcp_prefix(name);
    let owned_args: Option<Value>;
    let (name, arguments) = if manifest.is_offered(plugins, setup, name) {
        (name.to_owned(), arguments)
    } else if let Some((family, action)) = manifest.family_hint(plugins, setup, name) {
        let mut args = arguments.clone();
        if let Some(fields) = args.as_object_mut() {
            fields.entry("action".to_owned()).or_insert(json!(action));
        }
        owned_args = Some(args);
        (family, owned_args.as_ref().unwrap_or(arguments))
    } else {
        (name.to_owned(), arguments)
    };
    let name = name.as_str();
    let (tool, arguments) = match manifest.chosen(plugins, name, arguments) {
        Some(Ok(chosen)) => (chosen.tool, chosen.arguments),
        Some(Err(message)) => {
            let schema = inline_schema
                .then(|| manifest.error_schema_text(plugins, setup, name, arguments))
                .flatten();
            return invalid_with_schema(&message, schema.as_deref());
        }
        None => {
            let Some(tool) = manifest.tool(name).or_else(|| {
                plugins
                    .iter()
                    .find(|tool| tool.name == name && !manifest.declares(name))
            }) else {
                return content(vec![text(&format!("Unknown tool: {name}"))], true);
            };
            let arguments = tool.settle(arguments.clone());
            if let Err(message) = tool.validate(&arguments) {
                let schema = inline_schema
                    .then(|| manifest.error_schema_text(plugins, setup, name, &arguments))
                    .flatten();
                return invalid_with_schema(&message, schema.as_deref());
            }
            (tool, arguments)
        }
    };
    if manifest.tool(&tool.name).is_none() {
        return answer(
            tool,
            patient(
                "plugins.call",
                &json!({ "tool": tool.name, "arguments": arguments }),
            ),
        );
    }
    if tool.method == "browser.wait" {
        return answer(tool, wait_longer(patient, &arguments));
    }
    answer(tool, patient(&tool.method, &arguments))
}

/// A browser_wait longer than one call to Sikemux may take, asked again until its
/// condition holds or its time is up. Sikemux marks a wait it cut short with `cappedAtMs`.
fn wait_longer(patient: &Relay<'_>, arguments: &Value) -> Result<Value, String> {
    let started = std::time::Instant::now();
    let asked = Duration::from_millis(
        arguments
            .get("timeoutMs")
            .and_then(Value::as_u64)
            .unwrap_or(0),
    );
    let mut arguments = arguments.clone();
    let mut rounds = 0;
    loop {
        rounds += 1;
        let mut result = patient("browser.wait", &arguments)?;
        let cut_short = result
            .as_object_mut()
            .and_then(|fields| fields.remove("cappedAtMs"))
            .is_some();
        let left = asked.saturating_sub(started.elapsed());
        if !cut_short || result.get("met") != Some(&Value::Bool(false)) || left.is_zero() {
            if rounds > 1 {
                if let Some(fields) = result.as_object_mut() {
                    let waited = started.elapsed().as_millis() as u64;
                    fields.insert("waitedMs".into(), json!(waited));
                }
            }
            return Ok(result);
        }
        if let Some(fields) = arguments.as_object_mut() {
            fields.insert("timeoutMs".into(), json!(left.as_millis() as u64));
        }
    }
}

fn invalid(message: &str) -> Value {
    invalid_with_schema(message, None)
}

fn invalid_with_schema(message: &str, schema: Option<&str>) -> Value {
    let body = match schema {
        Some(schema) => format!("Input validation error: {message}\n\n{schema}"),
        None => format!("Input validation error: {message}"),
    };
    content(vec![text(&bound::bounded_text(&body))], true)
}

fn answer(tool: &Tool, result: Result<Value, String>) -> Value {
    match result {
        Ok(mut value)
            if tool.answer.is_some()
                && (value.get("data").is_some()
                    || (tool.answer.as_deref() == Some("screenshot")
                        && value.get("path").and_then(Value::as_str).is_some())) =>
        {
            // Bound non-image fields alongside the image payload so large metadata never slips through.
            let data = value.as_object_mut().and_then(|m| m.remove("data"));
            let mime = value.as_object_mut().and_then(|m| m.remove("mimeType"));
            let mut bounded = bound::bounded(value, |name| tool.takes(name));
            if let Some(map) = bounded.as_object_mut() {
                if let Some(d) = data {
                    map.insert("data".into(), d);
                }
                if let Some(m) = mime {
                    map.insert("mimeType".into(), m);
                }
            }
            content(content_for(tool.answer.as_deref(), &bounded), false)
        }
        Ok(value) => content(
            content_for(None, &bound::bounded(value, |name| tool.takes(name))),
            false,
        ),
        Err(message) => content(vec![text(&bound::bounded_text(&message))], true),
    }
}

/// A tool whose answer is a picture says so in the manifest. A `screenshot`
/// travels as an image block with the page's name beside it; any other kind,
/// including ones newer than this binary, as [`picture`].
fn content_for(kind: Option<&str>, value: &Value) -> Vec<Value> {
    if kind.is_none() {
        return vec![text(&value.to_string())];
    }
    if kind == Some("screenshot") {
        let field = |key: &str| value.get(key).and_then(Value::as_str).unwrap_or_default();
        let mime_type = value
            .get("mimeType")
            .and_then(Value::as_str)
            .unwrap_or("image/png");
        let saved_path = field("path");
        let loaded = value
            .get("data")
            .and_then(Value::as_str)
            .and_then(|data| shrink::for_model(data, mime_type))
            .map(|pic| (pic, true))
            .or_else(|| {
                if saved_path.is_empty() {
                    return None;
                }
                std::fs::read(saved_path)
                    .ok()
                    .and_then(|bytes| shrink::for_model_file(&bytes, mime_type))
                    .map(|pic| (pic, false))
            });
        if let Some((picture, show_scale)) = loaded {
            let mut caption = format!("{} {}", field("title"), field("url"))
                .trim()
                .to_owned();
            if show_scale {
                if let Some(scale) = picture.scale {
                    caption.push_str(&scaled_note(scale));
                }
            }
            if !saved_path.is_empty() {
                append_saved_line(&mut caption, saved_path, value);
            }
            if let Some(height) = value.get("cutAt").and_then(Value::as_f64) {
                caption.push_str(&format!("\n(cut at {height}px; the page is taller)"));
            }
            if !field("warning").is_empty() {
                caption.push_str("\nWarning: ");
                caption.push_str(field("warning"));
            }
            if !field("elements").is_empty() {
                caption.push('\n');
                caption.push_str(field("elements"));
            }
            let caption = caption.trim();
            return vec![
                image_block(&picture),
                text(if caption.is_empty() {
                    "screenshot"
                } else {
                    caption
                }),
            ];
        }
    }
    picture(value)
}

fn append_saved_line(caption: &mut String, path: &str, value: &Value) {
    match (
        value.get("width").and_then(Value::as_u64),
        value.get("height").and_then(Value::as_u64),
        value.get("bytes").and_then(Value::as_u64),
    ) {
        (Some(width), Some(height), Some(bytes)) => {
            caption.push_str(&format!(
                "\nsaved to {path} ({width}x{height}px, {bytes} bytes)"
            ));
        }
        _ => {
            caption.push_str(&format!("\nsaved to {path}"));
        }
    }
}

/// The image in an answer, with the rest of its fields beside it. An answer
/// that is not a picture is shown without its data, which would only spend
/// the agent's context.
fn picture(value: &Value) -> Vec<Value> {
    let Some(data) = value.get("data").and_then(Value::as_str) else {
        return vec![text(&value.to_string())];
    };
    let mime_type = value.get("mimeType").and_then(Value::as_str);
    let mut rest = value.clone();
    if let Some(fields) = rest.as_object_mut() {
        fields.remove("data");
        fields.remove("mimeType");
    }
    match mime_type {
        Some(mime_type) if mime_type.starts_with("image/") => {
            if let Some(picture) = shrink::for_model(data, mime_type) {
                let mut caption = rest.to_string();
                if let Some(scale) = picture.scale {
                    caption.push_str(&scaled_note(scale));
                }
                vec![image_block(&picture), text(&caption)]
            } else {
                vec![text(&format!(
                    "{rest} (invalid {mime_type} base64 payload omitted)"
                ))]
            }
        }
        _ => vec![text(&format!(
            "{rest} ({} bytes of {} left out)",
            data.len(),
            mime_type.unwrap_or("data")
        ))],
    }
}

fn image_block(picture: &shrink::Picture) -> Value {
    json!({ "type": "image", "data": picture.data, "mimeType": picture.mime_type })
}

fn scaled_note(scale: f64) -> String {
    format!(
        "\n(shown at {:.0}% of its size: divide a point in the picture by {scale:.3} for the page's own)",
        scale * 100.0
    )
}

fn text(body: &str) -> Value {
    json!({ "type": "text", "text": body })
}

fn content(blocks: Vec<Value>, is_error: bool) -> Value {
    json!({ "content": blocks, "isError": is_error })
}

fn reply(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn failure(id: Value, code: i32, message: &str, data: Option<Value>) -> Value {
    let mut error = json!({ "code": code, "message": message });
    if let (Some(data), Some(fields)) = (data, error.as_object_mut()) {
        fields.insert("data".into(), data);
    }
    json!({ "jsonrpc": "2.0", "id": id, "error": error })
}

fn emit(message: &Value) {
    let mut out = std::io::stdout();
    let _ = writeln!(out, "{message}");
    let _ = out.flush();
}

#[cfg(test)]
mod tests;
