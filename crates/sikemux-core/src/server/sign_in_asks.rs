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

pub(crate) fn resolve_harness(named: &str) -> Option<&'static AgentEntry> {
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

fn initial_harness_state(
    status: Option<&AgentStatus>,
    auth_expired: bool,
    reauth: bool,
    add_account: bool,
) -> SignInState {
    match status {
        Some(AgentStatus::Ready { .. }) if !auth_expired && !reauth && !add_account => {
            SignInState::SignedIn
        }
        _ => SignInState::Waiting,
    }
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
    let add_account = request
        .params
        .get("addAccount")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if add_account && asked_harnesses.is_empty() {
        return Err(
            "sign_in with addAccount: true needs harnesses: the multi-account harness(es) to add an account for"
                .into(),
        );
    }

    let mut connectors = Vec::new();
    let mut seen_connectors = BTreeSet::new();
    for named in asked_connectors {
        let Some((connector_id, connector_name)) = resolve_connector(core, named) else {
            let mut names: Vec<String> = manifests(core)
                .iter()
                .map(|manifest| manifest.name.clone())
                .collect();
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

    let reauth = request
        .params
        .get("reauth")
        .and_then(Value::as_bool)
        .unwrap_or(false);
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
        if add_account && !entry.accounts {
            let multi: Vec<&str> = agent_catalog::AGENTS
                .iter()
                .filter(|agent| agent.accounts)
                .map(|agent| agent.kind)
                .collect();
            return Err(format!(
                "{} does not support multiple accounts; addAccount only works for {}",
                entry.label,
                multi.join(", ")
            ));
        }
        if seen_harnesses.insert(entry.kind) {
            let status = harness_status(core, entry.kind, host_id.as_deref()).await;
            let auth_expired = {
                let key = host_id
                    .as_deref()
                    .unwrap_or(super::hosts::machine::LOCAL_KEY);
                core.hosts()
                    .machines
                    .auth_expired_at(key, entry.kind)
                    .is_some()
            };
            let missing = matches!(
                status,
                Some(AgentStatus::Missing | AgentStatus::Broken { .. })
            );
            let state = initial_harness_state(status.as_ref(), auth_expired, reauth, add_account);
            harnesses.push(SignInHarness {
                kind: entry.kind.to_owned(),
                name: entry.label.to_owned(),
                host_id: host_id.clone(),
                host_name: host_name.clone(),
                missing,
                add_account,
                state,
            });
        }
    }

    let card = build_card(core, &agent, why, connectors, harnesses);
    if card.done() {
        return Ok(json!({
            "shown": false,
            "alreadySignedIn": true,
            "note": "Every requested harness or connector is already signed in."
        }));
    }
    let note = if card.all_add_account() {
        "The person adds an account from the card in your chat. End your turn now: Sikemux messages you once it is ready."
    } else {
        "The person signs in from the card in your chat. End your turn now: Sikemux messages you once every item on it is signed in."
    };
    publish_card(core, &agent, card);
    Ok(json!({
        "shown": true,
        "note": note,
    }))
}

/// Resolves a connector by full id (`sikemux.aws` / `mcp.atlassian`), short id (`aws`),
/// or display name (`AWS`), returning `(plugin_id, display_name)`.
fn resolve_connector(core: &Core, named: &str) -> Option<(String, String)> {
    manifests(core)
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
        })
}

/// Emits an inline connector sign-in card when a connector tool call fails with missing or
/// expired auth, reusing any open card already waiting on that connector.
pub(crate) fn emit_connector_auth_card(
    core: &Core,
    agent_id: &str,
    plugin_id: &str,
    tool_name: &str,
    failure: &PluginFailure,
) -> Option<Value> {
    let (connector_id, connector_name) = resolve_connector(core, plugin_id)?;
    if super::plugins::disabled(core).contains(&connector_id) {
        return None;
    }
    let why = format!("Sign in to {connector_name} to run {tool_name}");
    let (card_id, _) = upsert_connector_card(
        core,
        agent_id,
        &why,
        vec![(connector_id.clone(), connector_name.clone())],
    );
    Some(json!({
        "needsSignIn": true,
        "shown": true,
        "cardId": card_id,
        "connector": connector_name,
        "connectorId": connector_id,
        "error": failure.message,
        "note": format!(
            "A sign-in card for {connector_name} is now in your chat ({}). End your turn now: Sikemux messages you once the person signs in so you can retry.",
            failure.message
        ),
    }))
}

/// Detects connector auth/SSO sign-in requests inside an `ask` and auto-emits a companion
/// in-chat sign-in card so the person can sign in with one click instead of asking for the card.
pub(crate) fn emit_connectors_for_ask(
    core: &Core,
    agent_id: &str,
    texts: &[&str],
    why: &str,
) -> Option<(String, Vec<String>)> {
    let detected = detect_connectors_needing_sign_in(core, texts);
    if detected.is_empty() {
        return None;
    }
    let names: Vec<String> = detected.iter().map(|(_, name)| name.clone()).collect();
    let (card_id, added_any) = upsert_connector_card(core, agent_id, why, detected);
    added_any.then_some((card_id, names))
}

/// Adds `wanted` connectors to `agent_id`'s open sign-in card (or opens a new card), preserving
/// any existing waiting connectors/harnesses. Returns `(card_id, published_new_or_updated)`.
fn upsert_connector_card(
    core: &Core,
    agent_id: &str,
    why: &str,
    wanted: Vec<(String, String)>,
) -> (String, bool) {
    if let Some((existing, _)) = waiting(core, agent_id) {
        let already_covered = wanted.iter().all(|(id, _)| {
            existing
                .connectors
                .iter()
                .any(|c| c.id == *id && c.state != SignInState::SignedIn)
        });
        if already_covered {
            return (existing.id, false);
        }
        let mut connectors = existing.connectors;
        for (id, name) in wanted {
            if let Some(found) = connectors.iter_mut().find(|c| c.id == id) {
                found.state = SignInState::Waiting;
            } else {
                connectors.push(SignInConnector {
                    id,
                    name,
                    state: SignInState::Waiting,
                });
            }
        }
        let card = build_card(
            core,
            agent_id,
            &existing.why,
            connectors,
            existing.harnesses,
        );
        let card_id = card.id.clone();
        publish_card(core, agent_id, card);
        return (card_id, true);
    }
    let connectors = wanted
        .into_iter()
        .map(|(id, name)| SignInConnector {
            id,
            name,
            state: SignInState::Waiting,
        })
        .collect();
    let card = build_card(core, agent_id, why, connectors, Vec::new());
    let card_id = card.id.clone();
    publish_card(core, agent_id, card);
    (card_id, true)
}

#[derive(Debug, PartialEq, Eq)]
enum Token {
    Word(String),
    Paren,
}

fn tokenize_sentence(sentence: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut chars = sentence.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '(' {
            // Collapse balanced parenthetical spans (e.g. AWS profile names) so
            // `<connector> sso (<profile>) is expired` stays adjacent.
            let mut look = chars.clone();
            if look.any(|inner| inner == ')') {
                for inner in chars.by_ref() {
                    if inner == ')' {
                        break;
                    }
                }
                tokens.push(Token::Paren);
                continue;
            }
        }
        if matches!(ch, '`' | '*') {
            continue;
        }
        if ch.is_alphanumeric() {
            let mut word = String::new();
            for lower in ch.to_lowercase() {
                word.push(lower);
            }
            while let Some(&next) = chars.peek() {
                if next.is_alphanumeric() {
                    chars.next();
                    for lower in next.to_lowercase() {
                        word.push(lower);
                    }
                } else if next == '-' {
                    let mut look = chars.clone();
                    look.next();
                    if look.peek().is_some_and(|after| after.is_alphanumeric()) {
                        chars.next();
                        word.push('-');
                    } else {
                        break;
                    }
                } else if matches!(next, '`' | '*') {
                    chars.next();
                } else {
                    break;
                }
            }
            tokens.push(Token::Word(word));
        }
    }
    tokens
}

fn word_at(tokens: &[Token], index: usize) -> Option<&str> {
    match tokens.get(index)? {
        Token::Word(word) => Some(word.as_str()),
        Token::Paren => None,
    }
}

fn words_match(tokens: &[Token], start: usize, expected: &[&str]) -> bool {
    expected
        .iter()
        .enumerate()
        .all(|(offset, want)| word_at(tokens, start + offset) == Some(*want))
}

fn ends_with_words(tokens: &[Token], end: usize, expected: &[&str]) -> bool {
    end >= expected.len() && words_match(tokens, end - expected.len(), expected)
}

fn is_auth_noun(word: &str) -> bool {
    matches!(
        word,
        "sso"
            | "auth"
            | "token"
            | "tokens"
            | "session"
            | "sessions"
            | "credential"
            | "credentials"
            | "login"
            | "oauth"
            | "sign-in"
            | "signin"
    )
}

fn is_discussion_noun(word: &str) -> bool {
    matches!(
        word,
        "bug"
            | "bugs"
            | "error"
            | "errors"
            | "handling"
            | "handler"
            | "test"
            | "tests"
            | "flow"
            | "page"
            | "screen"
            | "ui"
            | "pr"
            | "commit"
            | "issue"
            | "fix"
            | "migration"
            | "policy"
            | "ttl"
            | "expiry"
            | "logic"
            | "check"
            | "checks"
            | "behavior"
            | "behaviour"
    )
}

fn alias_matches_auth_request(tokens: &[Token], start: usize, alias: &[&str]) -> bool {
    let end = start + alias.len();
    let next_is_auth_noun = word_at(tokens, end).is_some_and(is_auth_noun);

    // 1. Check direct sign-in / re-auth / refresh imperative immediately before the alias.
    let mut pre = start;
    let mut saw_expired_before = false;
    for _ in 0..2 {
        let Some(prev) = pre.checked_sub(1).and_then(|ix| word_at(tokens, ix)) else {
            break;
        };
        if matches!(prev, "expired" | "stale") {
            saw_expired_before = true;
            pre -= 1;
        } else if matches!(prev, "the" | "your" | "our" | "my") {
            pre -= 1;
        } else {
            break;
        }
    }
    const SIGN_IN_PREFIXES: &[&[&str]] = &[
        &["sign", "in", "to"],
        &["sign", "in", "into"],
        &["sign", "back", "in", "to"],
        &["sign", "back", "in", "into"],
        &["sign-in", "to"],
        &["signin", "to"],
        &["log", "in", "to"],
        &["log", "in", "into"],
        &["log", "back", "in", "to"],
        &["login", "to"],
        &["log-in", "to"],
        &["reauth"],
        &["re-auth"],
        &["reauthenticate"],
        &["re-authenticate"],
        &["authenticate", "to"],
        &["authenticate", "into"],
    ];
    if SIGN_IN_PREFIXES
        .iter()
        .any(|prefix| ends_with_words(tokens, pre, prefix))
    {
        return true;
    }
    if ends_with_words(tokens, pre, &["reconnect"])
        && matches!(
            word_at(tokens, end),
            None | Some(
                "connector"
                    | "plugin"
                    | "integration"
                    | "account"
                    | "auth"
                    | "sso"
                    | "session"
                    | "token"
                    | "to"
                    | "for"
                    | "so"
                    | "before"
                    | "first"
                    | "and"
            )
        )
    {
        return true;
    }
    if (ends_with_words(tokens, pre, &["refresh"]) || ends_with_words(tokens, pre, &["renew"]))
        && (saw_expired_before || next_is_auth_noun)
    {
        return true;
    }
    if saw_expired_before
        && next_is_auth_noun
        && !word_at(tokens, end + 1).is_some_and(is_discussion_noun)
    {
        return true;
    }

    // 2. Check auth status/action immediately after the alias.
    if alias == ["aws"] && words_match(tokens, end, &["sso", "login"]) {
        return true;
    }
    let mut pos = end;
    let mut has_auth_noun = false;
    for _ in 0..2 {
        if word_at(tokens, pos).is_some_and(is_auth_noun) {
            has_auth_noun = true;
            pos += 1;
        } else {
            break;
        }
    }
    if has_auth_noun
        && matches!(
            word_at(tokens, pos),
            Some("refresh" | "reauth" | "re-auth" | "reauthentication" | "re-authentication")
        )
    {
        return true;
    }
    let mut saw_paren = false;
    if matches!(tokens.get(pos), Some(Token::Paren)) {
        saw_paren = true;
        pos += 1;
    }
    let mut saw_copula = false;
    for _ in 0..2 {
        if matches!(
            word_at(tokens, pos),
            Some("is" | "has" | "are" | "have" | "was" | "were" | "currently" | "still")
        ) {
            saw_copula = true;
            pos += 1;
        } else {
            break;
        }
    }
    if word_at(tokens, pos) == Some("expired") && (has_auth_noun || saw_copula || saw_paren) {
        return true;
    }
    const EXPIRED_PREDICATES: &[&[&str]] = &[
        &["signed", "out"],
        &["logged", "out"],
        &["not", "signed", "in"],
        &["not", "logged", "in"],
        &["not", "authenticated"],
        &["unauthenticated"],
        &["refresh", "failed"],
        &["needs", "sign-in"],
        &["needs", "signin"],
        &["needs", "sign", "in"],
        &["needs", "log", "in"],
        &["needs", "reauth"],
        &["needs", "re-auth"],
        &["needs", "reauthentication"],
        &["needs", "re-authentication"],
        &["needs", "refresh"],
        &["needs", "sso", "refresh"],
        &["needs", "auth", "refresh"],
        &["needs", "authentication"],
        &["need", "sign-in"],
        &["need", "signin"],
        &["need", "sign", "in"],
        &["need", "reauth"],
        &["need", "re-auth"],
        &["need", "refresh"],
        &["requires", "sign-in"],
        &["requires", "signin"],
        &["requires", "sign", "in"],
        &["requires", "reauth"],
        &["requires", "re-auth"],
        &["requires", "refresh"],
        &["requires", "authentication"],
    ];
    EXPIRED_PREDICATES
        .iter()
        .any(|predicate| words_match(tokens, pos, predicate))
}

fn connector_aliases(id: &str, name: &str) -> Vec<Vec<String>> {
    let mut raw = vec![name.to_lowercase()];
    if let Some(short) = id
        .strip_prefix("sikemux.")
        .or_else(|| id.strip_prefix("mcp."))
    {
        let short_lower = short.to_lowercase();
        if !raw.contains(&short_lower) {
            raw.push(short_lower);
        }
    }
    if id == "mcp.atlassian" || name.eq_ignore_ascii_case("atlassian") {
        raw.push("jira".to_owned());
        raw.push("confluence".to_owned());
    }
    if id == "sikemux.googleplay" {
        raw.push("play console".to_owned());
    }
    let mut out = Vec::new();
    for entry in raw {
        let words: Vec<String> = entry
            .split_whitespace()
            .filter(|part| !part.is_empty())
            .map(str::to_owned)
            .collect();
        if !words.is_empty() && !out.contains(&words) {
            out.push(words);
        }
    }
    out
}

fn sign_in_capable_connectors(core: &Core) -> Vec<(String, String)> {
    let disabled: BTreeSet<String> = super::plugins::disabled(core).into_iter().collect();
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for manifest in manifests(core) {
        if manifest.account_methods.is_empty() || disabled.contains(&manifest.id) {
            continue;
        }
        if seen.insert(manifest.id.clone()) {
            out.push((manifest.id.clone(), manifest.name.clone()));
        }
    }
    if let Some(provided) = core.config().plugins {
        for remote_name in provided.0.remote_names() {
            if let Some((id, name)) = provided.0.remote_lookup(&remote_name) {
                if !disabled.contains(&id) && seen.insert(id.clone()) {
                    out.push((id, name));
                }
            }
        }
    }
    out
}

/// Scans `texts` for explicit requests to sign in to or refresh expired auth for any enabled
/// sign-in-capable connector in `core`.
pub(crate) fn detect_connectors_needing_sign_in(
    core: &Core,
    texts: &[&str],
) -> Vec<(String, String)> {
    let candidates = sign_in_capable_connectors(core);
    if candidates.is_empty() {
        return Vec::new();
    }
    let sentences: Vec<Vec<Token>> = texts
        .iter()
        .flat_map(|text| text.split(['\n', '.', '?', '!', ';']))
        .map(tokenize_sentence)
        .filter(|tokens| !tokens.is_empty())
        .collect();
    if sentences.is_empty() {
        return Vec::new();
    }
    let mut matched = Vec::new();
    for (id, name) in candidates {
        let aliases = connector_aliases(&id, &name);
        let hit = aliases.iter().any(|alias| {
            let alias_refs: Vec<&str> = alias.iter().map(String::as_str).collect();
            sentences.iter().any(|tokens| {
                (0..tokens.len()).any(|start| {
                    words_match(tokens, start, &alias_refs)
                        && alias_matches_auth_request(tokens, start, &alias_refs)
                })
            })
        });
        if hit {
            matched.push((id, name));
        }
    }
    matched
}

/// Emits an inline harness install or sign-in card targeting `host` (`None` = local) for
/// `agent_id` (and its lead), marking the agent `NeedsYou` so the person can fix auth or
/// install the CLI directly from the transcript or Story Deck.
pub(crate) async fn emit_harness_card(
    core: &Arc<Core>,
    agent_id: &str,
    harness_kind: &str,
    host: Option<&super::remote::StoredLink>,
    missing_hint: Option<bool>,
    reauth: bool,
    why: &str,
) -> Result<Value, String> {
    let entry = resolve_harness(harness_kind)
        .ok_or_else(|| format!("no harness is called {harness_kind}"))?;
    let (host_id, host_name) = match host {
        Some(link) => {
            // Strictly restrict auto-emitted cards to own linked hosts.
            let verified = super::hosts::find(core, &link.id).map_err(|_| {
                format!(
                    "no own linked host is called {}; sign_in only targets your own hosts",
                    link.name
                )
            })?;
            (Some(verified.id), Some(verified.name))
        }
        None => (None, None),
    };
    let missing = match missing_hint {
        Some(missing) => missing,
        None => matches!(
            harness_status(core, entry.kind, host_id.as_deref()).await,
            Some(AgentStatus::Missing | AgentStatus::Broken { .. })
        ),
    };
    let harness = SignInHarness {
        kind: entry.kind.to_owned(),
        name: entry.label.to_owned(),
        host_id,
        host_name: host_name.clone(),
        missing,
        add_account: false,
        state: SignInState::Waiting,
    };
    let card = build_card(core, agent_id, why, Vec::new(), vec![harness]);
    let card_id = card.id.clone();
    publish_card(core, agent_id, card);
    let action = if missing {
        format!("install and sign in to {}", entry.label)
    } else if reauth {
        format!("sign back in to {}", entry.label)
    } else {
        format!("sign in to {}", entry.label)
    };
    let place = host_name
        .as_deref()
        .map(|name| format!(" on {name}"))
        .unwrap_or_default();
    Ok(json!({
        "needsSignIn": true,
        "shown": true,
        "cardId": card_id,
        "cli": entry.kind,
        "host": host_name,
        "missing": missing,
        "reauth": reauth,
        "note": format!(
            "A sign-in card is now in your chat so the person can {action}{place}. End your turn now: Sikemux messages you once it is ready so you can retry."
        ),
    }))
}

fn build_card(
    core: &Core,
    agent: &str,
    why: &str,
    connectors: Vec<SignInConnector>,
    harnesses: Vec<SignInHarness>,
) -> SignInCard {
    let id = uuid::Uuid::new_v4().simple().to_string();
    let name = (core.names().get(agent)).map_or_else(|| agent.to_owned(), |named| named.name);
    SignInCard {
        id,
        agent_id: agent.to_owned(),
        name,
        why: why.chars().take(200).collect(),
        connectors,
        harnesses,
        skipped: false,
    }
}

fn publish_card(core: &Core, agent: &str, card: SignInCard) {
    for (_, earlier) in open_cards(core) {
        if earlier.agent_id == agent {
            chief::drop_lines(core, &format!("{KEY}{}", earlier.id));
        }
    }
    let key = format!("{KEY}{}", card.id);
    let update = sikemux_fold::update::sign_in_notice(card);
    chief::put_line(core, agent, &key, update.clone());
    if let Some(lead) = core.workspaces().agent_leads().remove(agent) {
        chief::put_line(core, &lead, &key, update);
    }
    core.note_activity(agent, Activity::NeedsYou);
    tell(core);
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
        let state = match failed {
            Some(reason) => SignInState::Failed { reason },
            None if super::plugins::signed_in(&core, &plugin).await => SignInState::SignedIn,
            None => return,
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
/// `added_account` is true only when an explicit secondary-account sign-in settled, so passive
/// status probes for an existing primary account never prematurely finish an `add_account` card.
pub(crate) fn harness_moved(
    core: &Core,
    kind: &str,
    host_id: Option<&str>,
    missing: bool,
    state: SignInState,
    added_account: bool,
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
                let was_missing = harness.missing;
                if harness.missing != missing {
                    harness.missing = missing;
                    changed = true;
                }
                if harness.add_account {
                    if added_account || (matches!(state, SignInState::Failed { .. }) && missing) {
                        if harness.state != state {
                            harness.state = state.clone();
                            changed = true;
                        }
                    } else if was_missing
                        && !missing
                        && matches!(harness.state, SignInState::Failed { .. })
                    {
                        harness.state = SignInState::Waiting;
                        changed = true;
                    }
                } else if harness.state != state {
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
    if params.signed_in {
        let key = params
            .host_id
            .as_deref()
            .unwrap_or(super::hosts::machine::LOCAL_KEY);
        core.hosts().machines.note_auth_verified(
            key,
            &params.kind,
            sikemux_process::clock::epoch_ms(),
        );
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
        params.added_account,
    );
    Ok(())
}

async fn wake_completed(core: &Arc<Core>, completed: Vec<SignInCard>) {
    for card in completed {
        let names = card.all_labels();
        let text = if card.all_add_account() {
            format!(
                "The person added an account for {}. Carry on with what you needed it for: {}",
                names.join(" and "),
                card.why
            )
        } else {
            format!(
                "The person signed in to {}. Carry on with what you needed them for: {}",
                names.join(" and "),
                card.why
            )
        };
        let _ = super::messages::for_person_waiting(core, card.agent_id, text).await;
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
    if card.all_add_account() {
        format!("Add account for {}", names.join(", "))
    } else {
        format!("Sign in to {}", names.join(", "))
    }
}

pub(crate) fn dismiss(core: &Core, card: &SignInCardParams) {
    chief::change_lines(core, KEY, |update| {
        let Some(mut held) = card_of(update).filter(|held| held.open() && held.id == card.id)
        else {
            return false;
        };
        held.skipped = true;
        *update = sikemux_fold::update::sign_in_notice(held);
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
#[path = "sign_in_asks_tests.rs"]
mod tests;
