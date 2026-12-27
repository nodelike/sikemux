//! Core socket IPC loop, `browser.*` / `browser.stream.*` / `browser.takeover.*` dispatch,
//! Vault & Browser Profile resolvers, and idle auto-reap for `sikemux-browserd`.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use sikemux_base::cli::protocol::HarnessRequest;
use sikemux_browser::tools::{AgentProfileInfo, ResolvedAgentProfile, VaultResolved};
use sikemux_browser::{BrowserManager, ProfileStore, TabProfile};
use sikemux_calls::browser_profiles::{BrowserProfileResolveAnswer, BrowserProfileResolveParams};
use sikemux_calls::vault::{VaultResolveBrowserParams, VaultResolvedBrowser};
use sikemux_client::client::{ClientEvent, CoreClient};
use sikemux_process::clock::epoch_ms;
use sikemux_view::browser_profiles::{ProfileAccess, ProfileSource};
use sikemux_wire::protocol::{CallId, WindowAnswer, WindowCall};
use tokio::runtime::Handle;
use tokio::signal::unix::{signal, SignalKind};

use crate::host::HeadlessHost;

const IDLE_CHECK_INTERVAL: Duration = Duration::from_secs(15);

struct ActiveCallGuard {
    in_flight: Arc<AtomicUsize>,
    last_activity_ms: Arc<AtomicU64>,
}

impl ActiveCallGuard {
    fn acquire(in_flight: &Arc<AtomicUsize>, last_activity_ms: &Arc<AtomicU64>) -> Self {
        in_flight.fetch_add(1, Ordering::AcqRel);
        last_activity_ms.store(epoch_ms(), Ordering::Release);
        Self {
            in_flight: in_flight.clone(),
            last_activity_ms: last_activity_ms.clone(),
        }
    }
}

impl Drop for ActiveCallGuard {
    fn drop(&mut self) {
        self.last_activity_ms.store(epoch_ms(), Ordering::Release);
        self.in_flight.fetch_sub(1, Ordering::AcqRel);
    }
}

pub(crate) async fn run(
    socket: &Path,
    idle_timeout: Duration,
    engine: Arc<BrowserManager>,
    host: Arc<HeadlessHost>,
) -> Result<(), String> {
    let (client, mut events) = CoreClient::connect(socket).await.map_err(|error| {
        format!(
            "failed to connect to core socket {}: {error}",
            socket.display()
        )
    })?;
    let client = Arc::new(client);
    client
        .call("registerHeadlessBrowser", json!({}))
        .await
        .map_err(|error| format!("registerHeadlessBrowser failed: {error}"))?;

    let client_handle = Handle::current();
    let in_flight = Arc::new(AtomicUsize::new(0));
    let last_activity_ms = Arc::new(AtomicU64::new(epoch_ms()));
    let idle_ms = idle_timeout.as_millis().min(u64::MAX as u128) as u64;

    let mut idle_tick = tokio::time::interval(IDLE_CHECK_INTERVAL);
    idle_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    let mut sigterm = signal(SignalKind::terminate())
        .map_err(|error| format!("failed to install SIGTERM handler: {error}"))?;
    let mut sigint = signal(SignalKind::interrupt())
        .map_err(|error| format!("failed to install SIGINT handler: {error}"))?;

    loop {
        tokio::select! {
            event = events.recv() => {
                let Some(event) = event else {
                    break;
                };
                if let ClientEvent::WindowCall { call_id, call } = event {
                    let guard = ActiveCallGuard::acquire(&in_flight, &last_activity_ms);
                    dispatch_window_call(
                        call_id,
                        call,
                        &client,
                        &client_handle,
                        &engine,
                        &host,
                        guard,
                    );
                }
            }
            _ = idle_tick.tick() => {
                if in_flight.load(Ordering::Acquire) == 0 {
                    let idle_for = epoch_ms().saturating_sub(last_activity_ms.load(Ordering::Acquire));
                    if idle_for >= idle_ms && engine.is_idle_for_reap() {
                        eprintln!(
                            "sikemux-browserd: idle for {}s with no open tabs or streams; exiting cleanly",
                            idle_for / 1000
                        );
                        break;
                    }
                }
            }
            _ = sigterm.recv() => {
                break;
            }
            _ = sigint.recv() => {
                break;
            }
        }
    }

    Ok(())
}

fn dispatch_window_call(
    call_id: CallId,
    call: WindowCall,
    client: &Arc<CoreClient>,
    client_handle: &Handle,
    engine: &Arc<BrowserManager>,
    host: &Arc<HeadlessHost>,
    guard: ActiveCallGuard,
) {
    let WindowCall::Harness { request } = call else {
        client.answer_window(
            call_id,
            WindowAnswer::Error {
                message: "sikemux-browserd only handles browser tool calls".into(),
            },
        );
        return;
    };

    let request: HarnessRequest = match serde_json::from_value(request) {
        Ok(request) => request,
        Err(error) => {
            client.answer_window(
                call_id,
                WindowAnswer::Error {
                    message: format!("invalid headless browser request: {error}"),
                },
            );
            return;
        }
    };

    match request.method.as_str() {
        "browser.takeover.pin" => {
            let result = handle_takeover_pin(engine, request);
            client.answer_window(call_id, WindowAnswer::from(result));
        }
        "browser.takeover.release" => {
            let result = handle_takeover_release(engine, request);
            client.answer_window(call_id, WindowAnswer::from(result));
        }
        "browser.stream.start"
        | "browser.stream.next"
        | "browser.stream.input"
        | "browser.stream.stop"
        | "browser.stream.tabs"
        | "browser.stream.closeTab" => {
            let client = client.clone();
            let engine = engine.clone();
            let method = request.method;
            let params = request.params;
            tokio::spawn(async move {
                let _guard = guard;
                let result = sikemux_browser::stream::execute(&engine, &method, params).await;
                client.answer_window(call_id, WindowAnswer::from(result));
            });
        }
        "browser.stream.newTab" => {
            let client = client.clone();
            let engine = engine.clone();
            let host = host.clone();
            let params = request.params;
            tokio::spawn(async move {
                let _guard = guard;
                let result = handle_stream_new_tab(&client, &engine, &host, params).await;
                client.answer_window(call_id, WindowAnswer::from(result));
            });
        }
        method if method.starts_with("browser.") => {
            if let Some(agent_id) = request.agent_id.as_deref() {
                host.ensure_bounds(agent_id);
            }
            let worker_client = client.clone();
            let client_handle = client_handle.clone();
            let engine = engine.clone();
            let spawned = std::thread::Builder::new()
                .name("sikemux-browserd-call".into())
                .spawn(move || {
                    let _guard = guard;
                    let result =
                        run_browser_tool(&worker_client, &client_handle, &engine, &request);
                    worker_client.answer_window(call_id, WindowAnswer::from(result));
                });
            if let Err(error) = spawned {
                client.answer_window(
                    call_id,
                    WindowAnswer::Error {
                        message: format!("failed to spawn browser tool worker: {error}"),
                    },
                );
            }
        }
        other => {
            client.answer_window(
                call_id,
                WindowAnswer::Error {
                    message: format!("sikemux-browserd does not handle {other}"),
                },
            );
        }
    }
}

fn run_browser_tool(
    client: &Arc<CoreClient>,
    client_handle: &Handle,
    engine: &BrowserManager,
    request: &HarnessRequest,
) -> Result<Value, String> {
    let agent = request.agent_id.clone().unwrap_or_default();
    let project = request.project.clone();

    let profile_client = client.clone();
    let profile_handle = client_handle.clone();
    let profile_agent = agent.clone();
    let profile_project = project;
    let resolve_profile = move |explicit: Option<String>, url: String| {
        let client = profile_client.clone();
        let handle = profile_handle.clone();
        let params = BrowserProfileResolveParams {
            project: (!profile_project.is_empty()).then(|| profile_project.clone()),
            agent_id: (!profile_agent.is_empty()).then(|| profile_agent.clone()),
            explicit_profile: explicit,
            tab_override: None,
            tab_override_by: None,
            url: Some(url),
        };
        Box::pin(async move { resolve_profile_via_core(&client, &handle, params).await })
            as Pin<Box<dyn Future<Output = Result<ResolvedAgentProfile, String>>>>
    };

    let vault_client = client.clone();
    let vault_handle = client_handle.clone();
    let vault_agent = agent;
    let resolve_vault = move |reference: String, domain: String, tool: String, for_upload: bool| {
        let client = vault_client.clone();
        let handle = vault_handle.clone();
        let params = VaultResolveBrowserParams {
            agent_id: vault_agent.clone(),
            reference,
            domain,
            tool,
            for_upload,
        };
        Box::pin(async move { resolve_vault_via_core(&client, &handle, params).await })
            as Pin<Box<dyn Future<Output = Result<VaultResolved, String>>>>
    };

    sikemux_browser::tools::execute_with_host(
        engine,
        request,
        Some(&resolve_vault),
        Some(&resolve_profile),
        &[],
    )
}

async fn resolve_profile_via_core(
    client: &Arc<CoreClient>,
    handle: &Handle,
    params: BrowserProfileResolveParams,
) -> Result<ResolvedAgentProfile, String> {
    let encoded = serde_json::to_value(params).map_err(|error| error.to_string())?;
    let client = client.clone();
    let raw = handle
        .spawn(async move { client.call("browserProfileResolve", encoded).await })
        .await
        .map_err(|error| format!("profile resolver task failed: {error}"))?
        .map_err(|error| error.to_string())?;
    let answer: BrowserProfileResolveAnswer = serde_json::from_value(raw)
        .map_err(|error| format!("invalid profile response: {error}"))?;

    let resolved = answer.resolved;
    let is_override = matches!(
        resolved.source,
        ProfileSource::AgentOverride | ProfileSource::TabOverride
    );
    let store = ProfileStore::for_profile(&resolved.profile.id, resolved.profile.is_default_store);
    let default_id = answer.inherited.profile.id;
    let profiles = answer
        .profiles
        .into_iter()
        .map(|profile| AgentProfileInfo {
            is_default: profile.id == default_id,
            access: match profile.access {
                ProfileAccess::Standard => "standard",
                ProfileAccess::AskOutsideProject => "ask",
                ProfileAccess::ManualOnly => "manualOnly",
            },
            id: profile.id,
            slug: profile.slug,
            name: profile.name,
            description: profile.description,
        })
        .collect();
    Ok(ResolvedAgentProfile {
        tab_profile: TabProfile {
            profile_id: Some(resolved.profile.id),
            store,
            is_override,
            override_by: resolved.source_label.filter(|_| is_override),
        },
        slug: resolved.profile.slug,
        profiles,
    })
}

async fn resolve_vault_via_core(
    client: &Arc<CoreClient>,
    handle: &Handle,
    params: VaultResolveBrowserParams,
) -> Result<VaultResolved, String> {
    let encoded = serde_json::to_value(params).map_err(|error| error.to_string())?;
    let client = client.clone();
    let raw = handle
        .spawn(async move { client.call("vaultResolveBrowser", encoded).await })
        .await
        .map_err(|error| format!("vault resolver task failed: {error}"))?
        .map_err(|error| error.to_string())?;
    let resolved: VaultResolvedBrowser =
        serde_json::from_value(raw).map_err(|error| format!("invalid vault response: {error}"))?;
    Ok(match resolved {
        VaultResolvedBrowser::Text {
            value,
            masked_label,
            redaction_tokens,
            sensitive,
            ..
        } => VaultResolved::Text {
            value,
            masked_label,
            redaction_tokens,
            sensitive,
        },
        VaultResolvedBrowser::Credentials {
            username,
            password,
            masked_label,
            redaction_tokens,
            ..
        } => VaultResolved::Credentials {
            username,
            password,
            masked_label,
            redaction_tokens,
        },
        VaultResolvedBrowser::File {
            staged_path,
            display_name,
            ..
        } => VaultResolved::File {
            staged_path: PathBuf::from(staged_path),
            display_name,
        },
    })
}

async fn handle_stream_new_tab(
    client: &Arc<CoreClient>,
    engine: &BrowserManager,
    host: &HeadlessHost,
    raw_params: Value,
) -> Result<Value, String> {
    let params: sikemux_browser::stream::StreamNewTabParams =
        serde_json::from_value(raw_params).map_err(|error| error.to_string())?;
    host.ensure_bounds(&params.agent_id);
    let profile = match client
        .call(
            "browserProfileResolve",
            serde_json::to_value(BrowserProfileResolveParams {
                project: None,
                agent_id: Some(params.agent_id.clone()),
                explicit_profile: None,
                tab_override: None,
                tab_override_by: None,
                url: params.url.clone(),
            })
            .unwrap_or(Value::Null),
        )
        .await
        .ok()
        .and_then(|value| serde_json::from_value::<BrowserProfileResolveAnswer>(value).ok())
    {
        Some(answer) => {
            let resolved = answer.resolved;
            let store =
                ProfileStore::for_profile(&resolved.profile.id, resolved.profile.is_default_store);
            TabProfile {
                profile_id: Some(resolved.profile.id),
                store,
                is_override: false,
                override_by: None,
            }
        }
        None => TabProfile::default(),
    };
    let tab_id = engine
        .open_tab_in_profile(
            &params.agent_id,
            params.url.as_deref(),
            None,
            true,
            false,
            profile,
        )
        .await
        .map_err(|error| error.to_string())?;
    engine.keep(&params.agent_id, &tab_id);
    Ok(json!({ "tabId": tab_id }))
}

fn handle_takeover_pin(engine: &BrowserManager, request: HarnessRequest) -> Result<Value, String> {
    let Some(agent_id) = request.agent_id else {
        return Ok(json!({ "tab": null }));
    };
    let requested = request
        .params
        .get("tabId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty());
    let allowed_agents: Vec<String> = request
        .params
        .get("allowedAgents")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_else(|| vec![agent_id.clone()]);
    let resolved = match requested {
        Some(tab_id) => match engine.page(&agent_id, tab_id) {
            Some(page) => Some((agent_id, tab_id.to_owned(), page)),
            None => match engine
                .owner_of(tab_id)
                .filter(|owner| allowed_agents.iter().any(|allowed| allowed == owner))
            {
                Some(owner) => engine
                    .page(&owner, tab_id)
                    .map(|page| (owner, tab_id.to_owned(), page)),
                None => {
                    return Err(format!("tab {tab_id} is not one of your open browser tabs"));
                }
            },
        },
        None => engine.active_tab_id(&agent_id).and_then(|tab_id| {
            let page = engine.page(&agent_id, &tab_id)?;
            let valid = !page.url.is_empty()
                && page.url != sikemux_browser::BLANK_URL
                && !engine.is_artifact_page(&page)
                && !sikemux_pages::is_internal_page_url(&page.url);
            valid.then_some((agent_id, tab_id, page))
        }),
    };
    let tab = resolved.map(|(owner_agent_id, tab_id, page)| {
        engine.pin_takeover(&tab_id);
        sikemux_view::calls::CallTab {
            agent_id: owner_agent_id,
            tab_id,
            profile_id: page.profile_id,
            url: page.url,
        }
    });
    Ok(json!({ "tab": tab }))
}

fn handle_takeover_release(
    engine: &BrowserManager,
    request: HarnessRequest,
) -> Result<Value, String> {
    let Some(tab_id) = request.params.get("tabId").and_then(Value::as_str) else {
        return Ok(json!({ "currentUrl": null }));
    };
    let current_url = engine.release_takeover(tab_id);
    Ok(json!({ "currentUrl": current_url }))
}
