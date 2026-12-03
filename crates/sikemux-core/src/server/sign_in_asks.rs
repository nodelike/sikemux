//! The `sign_in` tool: a card in the agent's chat, and in its lead's, with a row for each
//! connector or agent harness the person signs in to from there. Each sign-in moves its row, and
//! once every one is signed in the card folds to a line and the agent is told to carry on.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use sikemux_agents::agent_accounts::status::AgentStatus;
use sikemux_calls::agent_accounts::Installed;
use sikemux_calls::plugins::{SignInCardParams, SyncSignInHarnessParams};
use sikemux_plugin_api::FailureCategory;
use sikemux_view::chat::{SignInCard, SignInConnector, SignInHarness, SignInState};

use super::activity::{Activity, ActivityCore};
use super::changed::{ChangedCore, What};
use super::chief;
use super::parts::Parts;
use super::plugins::{manifests, PluginFailure};
use super::workspace_state::WorkspaceParts;
use super::{Core, CoreResult};
use crate::agent_catalog::{self, AgentEntry};
use crate::cli::protocol::HarnessRequest;
use crate::server::board_state::BoardParts;

const KEY: &str = "signin|";
const REMOTE_SETUP_TIMEOUT: Duration = Duration::from_secs(5);

fn resolve_harness(named: &str) -> Option<&'static AgentEntry> {
    let trimmed = named.trim();
    if trimmed.eq_ignore_ascii_case("agy") {
        return agent_catalog::agent("antigravity");
    }
    agent_catalog::AGENTS.iter().find(|entry| {
        entry.kind.eq_ignore_ascii_case(trimmed)
            || entry.label.eq_ignore_ascii_case(trimmed)
            || entry.command.eq_ignore_ascii_case(trimmed)
    })
}

async fn harness_status(
    core: &Arc<Core>,
    kind: &str,
    host_id: Option<&str>,
) -> Option<AgentStatus> {
    let listed: Vec<Installed> = match host_id {
        None => super::agent_accounts::setup(core).await.ok()?,
        Some(host) => {
            let answer = tokio::time::timeout(
                REMOTE_SETUP_TIMEOUT,
                super::hosts::route::act(core, host, "agentSetup", json!({})),
            )
            .await
            .ok()?
            .ok()?;
            serde_json::from_value(answer).ok()?
        }
    };
    listed
        .into_iter()
        .find(|agent| agent.kind == kind)
        .map(|agent| agent.status)
}

pub(crate) async fn tool(core: &Arc<Core>, request: &HarnessRequest) -> Result<Value, String> {
    let agent = (request.agent_id.clone()).ok_or("sign_in needs the calling agent's id")?;
    let why = (request.params.get("why").and_then(Value::as_str))
        .map(str::trim)
        .filter(|why| !why.is_empty())
        .ok_or("sign_in needs why: what you need the sign-in for")?;
    let asked_connectors: Vec<&str> = (request.params.get("connectors").and_then(Value::as_array))
        .map(|asked| asked.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let asked_harnesses: Vec<&str> = (request.params.get("harnesses").and_then(Value::as_array))
        .map(|asked| asked.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if asked_connectors.is_empty() && asked_harnesses.is_empty() {
        return Err("sign_in needs connectors and/or harnesses: the ones that need sign-in".into());
    }

    let known = manifests(core);
    let mut connectors = Vec::new();
    let mut seen_connectors = BTreeSet::new();
    for named in asked_connectors {
        let found = known
            .iter()
            .find(|manifest| {
                manifest.id == named
                    || manifest.id.strip_prefix("sikemux.") == Some(named)
                    || manifest.name.eq_ignore_ascii_case(named)
            })
            .map(|manifest| (manifest.id.clone(), manifest.name.clone()))
            .or_else(|| {
                core.config()
                    .plugins
                    .and_then(|provided| provided.0.remote_lookup(named))
            });
        let Some((connector_id, connector_name)) = found else {
            let mut names: Vec<String> =
                known.iter().map(|manifest| manifest.name.clone()).collect();
            if let Some(provided) = core.config().plugins {
                names.extend(provided.0.remote_names());
            }
            return Err(format!(
                "no connector is called {named}; available connectors are {}",
                names.join(", ")
            ));
        };
        if seen_connectors.insert(connector_id.clone()) {
            connectors.push(SignInConnector {
                id: connector_id,
                name: connector_name,
                state: SignInState::Waiting,
            });
        }
    }

    let raw_host = request
        .params
        .get("host")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|host| {
            !host.is_empty()
                && !host.eq_ignore_ascii_case("this")
                && !host.eq_ignore_ascii_case("local")
        });
    let (host_id, host_name) = match raw_host {
        Some(wanted) => {
            // super::hosts::find searches only core.remote().links() (own personal hosts),
            // never teammate or org hosts on server/peer.rs.
            let link = super::hosts::find(core, wanted).map_err(|_| {
                format!(
                    "no own linked host is called {wanted}; sign_in only targets your own hosts"
                )
            })?;
            (Some(link.id), Some(link.name))
        }
        None => (None, None),
    };

    let mut harnesses = Vec::new();
    let mut seen_harnesses = BTreeSet::new();
    for named in asked_harnesses {
        let Some(entry) = resolve_harness(named) else {
            let names: Vec<&str> = agent_catalog::AGENTS
                .iter()
                .map(|entry| entry.kind)
                .collect();
            return Err(format!(
                "no harness is called {named}; supported harnesses are {}",
                names.join(", ")
            ));
        };
        if seen_harnesses.insert(entry.kind) {
            let status = harness_status(core, entry.kind, host_id.as_deref()).await;
            let missing = matches!(
                status,
                Some(AgentStatus::Missing | AgentStatus::Broken { .. })
            );
            let state = match status {
                Some(AgentStatus::Ready { .. }) => SignInState::SignedIn,
                _ => SignInState::Waiting,
            };
            harnesses.push(SignInHarness {
                kind: entry.kind.to_owned(),
                name: entry.label.to_owned(),
                host_id: host_id.clone(),
                host_name: host_name.clone(),
                missing,
                state,
            });
        }
    }

    for (_, earlier) in open_cards(core) {
        if earlier.agent_id == agent {
            chief::drop_lines(core, &format!("{KEY}{}", earlier.id));
        }
    }
    let id = uuid::Uuid::new_v4().simple().to_string();
    let name = (core.names().get(&agent)).map_or_else(|| agent.clone(), |named| named.name);
    let card = SignInCard {
        id,
        agent_id: agent.clone(),
        name,
        why: why.chars().take(200).collect(),
        connectors,
        harnesses,
        skipped: false,
    };
    if card.done() {
        return Ok(json!({
            "shown": false,
            "alreadySignedIn": true,
            "note": "Every requested harness or connector is already signed in."
        }));
    }
    let key = format!("{KEY}{}", card.id);
    let update = sikemux_fold::update::sign_in_notice(card.clone());
    chief::put_line(core, &agent, &key, update.clone());
    if let Some(lead) = core.workspaces().agent_leads().remove(&agent) {
        chief::put_line(core, &lead, &key, update);
    }
    core.note_activity(&agent, Activity::NeedsYou);
    tell(core);
    Ok(json!({
        "shown": true,
        "note": "The person signs in from the card in your chat. End your turn now: Sikemux messages you once every item on it is signed in."
    }))
}

/// A sign-in of `plugin` ended, failed when `failure` says so: the cards that wait on it say how
/// it stands, and each one that has every connector back tells its agent.
pub(crate) fn moved(core: &Core, plugin: &str, failure: Option<&PluginFailure>) {
    let waiting = open_cards(core)
        .iter()
        .any(|(_, card)| (card.connectors.iter()).any(|connector| connector.id == plugin));
    let (true, Some(core), Ok(runtime)) =
        (waiting, core.arc(), tokio::runtime::Handle::try_current())
    else {
        return;
    };
    let plugin = plugin.to_owned();
    let failed = failure
        .filter(|failure| {
            !matches!(
                failure.category,
                FailureCategory::StreamClosed | FailureCategory::Stopped
            )
        })
        .map(|failure| failure.message.clone());
    runtime.spawn(async move {
        let listed = super::plugins::listed(&core).await;
        let signed_in = (listed.iter().find(|listed| listed.id == plugin))
            .and_then(|listed| listed.signed_in)
            .unwrap_or(false);
        let state = match (signed_in, failed) {
            (true, _) => SignInState::SignedIn,
            (false, Some(reason)) => SignInState::Failed { reason },
            (false, None) => return,
        };
        let mut back = Vec::new();
        chief::change_lines(&core, KEY, |update| {
            let Some(mut card) = card_of(update) else {
                return false;
            };
            let was_open = card.open();
            let mut changed = false;
            for connector in &mut card.connectors {
                if connector.id == plugin && connector.state != state {
                    connector.state = state.clone();
                    changed = true;
                }
            }
            if !changed || !was_open {
                return false;
            }
            if card.done() && !back.iter().any(|done: &SignInCard| done.id == card.id) {
                back.push(card.clone());
            }
            *update = sikemux_fold::update::sign_in_notice(card);
            true
        });
        tell(&core);
        wake_completed(&core, back).await;
    });
}

/// Updates open sign-in cards waiting on a harness install or sign-in on `host_id` (`None` = local).
pub(crate) fn harness_moved(
    core: &Core,
    kind: &str,
    host_id: Option<&str>,
    missing: bool,
    state: SignInState,
) {
    let waiting = open_cards(core).iter().any(|(_, card)| {
        card.harnesses
            .iter()
            .any(|harness| harness.kind == kind && harness.host_id.as_deref() == host_id)
    });
    if !waiting {
        return;
    }
    let mut back = Vec::new();
    chief::change_lines(core, KEY, |update| {
        let Some(mut card) = card_of(update) else {
            return false;
        };
        let was_open = card.open();
        let mut changed = false;
        for harness in &mut card.harnesses {
            if harness.kind == kind && harness.host_id.as_deref() == host_id {
                if harness.missing != missing {
                    harness.missing = missing;
                    changed = true;
                }
                if harness.state != state {
                    harness.state = state.clone();
                    changed = true;
                }
            }
        }
        if !changed || !was_open {
            return false;
        }
        if card.done() && !back.iter().any(|done: &SignInCard| done.id == card.id) {
            back.push(card.clone());
        }
        *update = sikemux_fold::update::sign_in_notice(card);
        true
    });
    tell(core);
    if !back.is_empty() {
        if let (Some(core), Ok(runtime)) = (core.arc(), tokio::runtime::Handle::try_current()) {
            runtime.spawn(async move {
                wake_completed(&core, back).await;
            });
        }
    }
}

/// Owner-only RPC called by the window after a remote harness install or sign-in settles so
/// any open in-transcript card updates live and wakes the waiting agent.
pub(crate) async fn sync_harness(
    core: &Arc<Core>,
    params: SyncSignInHarnessParams,
) -> CoreResult<()> {
    if let Some(host_id) = params.host_id.as_deref() {
        // Strictly restrict remote card updates to own linked hosts.
        super::hosts::find(core, host_id)
            .map_err(|_| "Host is not one of your own linked hosts")?;
    }
    let state = match (params.signed_in, params.failed) {
        (true, _) => SignInState::SignedIn,
        (false, Some(reason)) => SignInState::Failed { reason },
        (false, None) => SignInState::Waiting,
    };
    harness_moved(
        core,
        &params.kind,
        params.host_id.as_deref(),
        params.missing,
        state,
    );
    Ok(())
}

async fn wake_completed(core: &Arc<Core>, completed: Vec<SignInCard>) {
    for card in completed {
        let names = card.all_labels();
        let text = format!(
            "The person signed in to {}. Carry on with what you needed them for: {}",
            names.join(" and "),
            card.why
        );
        let _ = super::messages::from_sikemux(core, card.agent_id, text).await;
    }
}

/// The cards still waiting on a sign-in, once each, with a chat that holds it.
fn open_cards(core: &Core) -> Vec<(String, SignInCard)> {
    let mut seen = BTreeSet::new();
    (chief::lines_under(core, KEY).into_iter())
        .filter_map(|(agent, update)| Some((agent, card_of(&update)?)))
        .filter(|(_, card)| card.open() && seen.insert(card.id.clone()))
        .collect()
}

/// The card `agent` waits on the person with, and since when.
pub(crate) fn waiting(core: &Core, agent: &str) -> Option<(SignInCard, u64)> {
    (chief::own_lines(core, agent, KEY).into_iter())
        .filter_map(|(update, at)| Some((card_of(&update)?, at)))
        .find(|(card, _)| card.agent_id == agent && card.open())
}

/// What `card` waits on the person for, in one line.
pub(crate) fn words(card: &SignInCard) -> String {
    let names = card.left_labels();
    format!("Sign in to {}", names.join(", "))
}

pub(crate) fn dismiss(core: &Core, card: &SignInCardParams) {
    skip(core, |held| held.id == card.id);
}

/// The person wrote to `agent` with its card still open.
pub(crate) fn moved_on(core: &Core, agent: &str) {
    if waiting(core, agent).is_some() {
        skip(core, |held| held.agent_id == agent);
    }
}

fn skip(core: &Core, which: impl Fn(&SignInCard) -> bool) {
    chief::change_lines(core, KEY, |update| {
        let Some(mut card) = card_of(update).filter(|card| card.open() && which(card)) else {
            return false;
        };
        card.skipped = true;
        *update = sikemux_fold::update::sign_in_notice(card);
        true
    });
    tell(core);
}

/// An agent began or stopped waiting on the person.
fn tell(core: &Core) {
    core.boards().wake.now();
    core.changed(What::Agents);
    super::hosts::route::rows_moved(core);
}

fn card_of(update: &Value) -> Option<SignInCard> {
    serde_json::from_value(update.get("signIn")?.clone()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::ServerCore;

    #[test]
    fn resolve_harness_accepts_canonical_and_alias_names() {
        assert_eq!(resolve_harness("agy").map(|e| e.kind), Some("antigravity"));
        assert_eq!(
            resolve_harness("Antigravity").map(|e| e.kind),
            Some("antigravity")
        );
        assert_eq!(resolve_harness("claude").map(|e| e.kind), Some("claude"));
        assert_eq!(resolve_harness("codex").map(|e| e.kind), Some("codex"));
        assert_eq!(resolve_harness("grok").map(|e| e.kind), Some("grok"));
        assert_eq!(
            resolve_harness("opencode").map(|e| e.kind),
            Some("opencode")
        );
        assert!(resolve_harness("nonexistent").is_none());
    }

    #[tokio::test]
    async fn sign_in_tool_rejects_unknown_or_teammate_hosts() {
        let core =
            Arc::new(Core::new(sikemux_wire::protocol::BuildIdentity::default(), None).unwrap());
        let request = HarnessRequest {
            id: "1".into(),
            method: "plugins.signin".into(),
            params: json!({
                "harnesses": ["antigravity"],
                "host": "teammate-org-host",
                "why": "run a build on remote host"
            }),
            agent_id: Some("agent-test".into()),
            project: String::new(),
        };
        let err = tool(&core, &request).await.unwrap_err();
        assert!(
            err.contains("own linked host") || err.contains("own hosts"),
            "unexpected error: {err}"
        );
    }
}
