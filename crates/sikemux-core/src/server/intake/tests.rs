#![allow(
    clippy::indexing_slicing,
    clippy::string_slice,
    clippy::unwrap_used,
    clippy::expect_used
)]

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Map, Value};
use sikemux_agents::launch::providers::{
    AnthropicApi, AnthropicAuth, Custom, KeySpec, Kind, LocalDiscoveryUpdate, OrgKey, Provider,
    ProviderOrg, Providers,
};
use sikemux_calls::workspace::AddProjectParams;
use sikemux_view::changed::Topic;
use sikemux_view::intake::{
    RoutedPartView, ThoughtAction, ThoughtDelivery, ThoughtDispatchState, ThoughtDumpRequest,
    ThoughtListRequest, ThoughtReceiptActionKind, ThoughtReceiptActionRequest, ThoughtReceiptView,
    ThoughtScopeLock, ThoughtSource, ThoughtTargetKind, ThoughtTrustTier,
};
use sikemux_view::work::WorkLifecycle;
use sikemux_wire::protocol::{BuildIdentity, ChatLaunch, Event, PermissionMode, ServerMessage};

use super::directory::{
    build_routing_directory, DirectoryAsk, DirectoryProject, DirectorySpace, DirectoryWork,
    RoutingDirectory, MAX_ACTIVE_WORKS_PER_SPACE, MAX_DIRECTORY_CHARS, MAX_DIRECTORY_TOKENS,
};
use super::receipts::{
    dispatch_part_live, handle_receipt_action, resolve_chief_project_id,
    schedule_grace_flush_after, DispatchedResult, MovePayload, ReceiptRecord, ReceiptStore,
    GRACE_HOLD_MS, RETRACT_WINDOW_MS,
};
use super::router::{
    complete_with_endpoints, route_thought, select_non_org_providers,
    select_non_org_providers_from, ResolvedRouterEndpoint, RouterCompletion, RouterLlmBackend,
    RouterMessage, ThoughtEnvelope,
};
use super::Intake;
use crate::server::access::Peer;
use crate::server::changed;
use crate::server::chat::{self, ChatCommand};
use crate::server::chat_state::ChatParts;
use crate::server::connection::ClientConn;
use crate::server::device_view::DeviceViewCore;
use crate::server::parts::Parts;
use crate::server::serving::ServeCore;
use crate::server::space::taint::TaintRegistry;
use crate::server::workspace;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::{Core, ServerCore};

struct MockBackend {
    response: String,
    provider_label: String,
    calls: Arc<AtomicUsize>,
}

impl MockBackend {
    fn new(response: &str) -> (Self, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        (
            Self {
                response: response.to_owned(),
                provider_label: "local:omlx/qwen-small".to_owned(),
                calls: calls.clone(),
            },
            calls,
        )
    }
}

impl RouterLlmBackend for MockBackend {
    fn complete<'a>(
        &'a self,
        _messages: &'a [RouterMessage],
        _max_tokens: u32,
    ) -> Pin<Box<dyn Future<Output = Result<RouterCompletion, String>> + Send + 'a>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let text = self.response.clone();
        let provider_label = self.provider_label.clone();
        Box::pin(async move {
            Ok(RouterCompletion {
                text,
                provider_label,
            })
        })
    }
}

fn sample_directory() -> RoutingDirectory {
    let spaces = vec![
        DirectorySpace {
            id: "space-acme-fin".into(),
            name: "Acme Finance".into(),
            slug: "acme-finance".into(),
            org_id: Some("org-acme".into()),
            org_label: Some("Acme Corp".into()),
            chief_name: Some("Clara".into()),
            chief_cli: Some("claude".into()),
        },
        DirectorySpace {
            id: "space-beta-legal".into(),
            name: "Beta Legal".into(),
            slug: "beta-legal".into(),
            org_id: Some("org-beta".into()),
            org_label: Some("Beta LLC".into()),
            chief_name: Some("Marcus".into()),
            chief_cli: Some("codex".into()),
        },
        DirectorySpace {
            id: "space-personal".into(),
            name: "Personal Ops".into(),
            slug: "personal-ops".into(),
            org_id: None,
            org_label: None,
            chief_name: Some("Nova".into()),
            chief_cli: Some("antigravity".into()),
        },
    ];

    let projects = vec![
        DirectoryProject {
            path: "/work/acme/treasury".into(),
            name: "Q3 Treasury".into(),
            slug: "q3-treasury".into(),
            space_id: Some("space-acme-fin".into()),
            org_id: Some("org-acme".into()),
            org_label: Some("Acme Corp".into()),
            mission: "Manage quarterly cashflow and vendor invoices".into(),
            owns: vec!["invoices".into(), "pricing".into(), "budget".into()],
            chief_name: Some("Elena".into()),
            chief_cli: Some("claude".into()),
        },
        DirectoryProject {
            path: "/work/beta/contracts".into(),
            name: "Partner Contracts".into(),
            slug: "partner-contracts".into(),
            space_id: Some("space-beta-legal".into()),
            org_id: Some("org-beta".into()),
            org_label: Some("Beta LLC".into()),
            mission: "Review vendor agreements and NDA renewals".into(),
            owns: vec!["msa".into(), "nda".into(), "redlines".into()],
            chief_name: Some("Devon".into()),
            chief_cli: Some("codex".into()),
        },
        DirectoryProject {
            path: "/personal/travel".into(),
            name: "Family Travel".into(),
            slug: "family-travel".into(),
            space_id: Some("space-personal".into()),
            org_id: None,
            org_label: None,
            mission: "Plan flights and hotels".into(),
            owns: vec!["flights".into(), "hotels".into()],
            chief_name: None,
            chief_cli: None,
        },
    ];

    let works = vec![
        DirectoryWork {
            id: 42,
            title: "Reconcile September vendor ledger".into(),
            project: "/work/acme/treasury".into(),
            space_id: Some("space-acme-fin".into()),
            org_id: Some("org-acme".into()),
            state: "Running".into(),
            lifecycle: WorkLifecycle::Finite,
            trust_tier: ThoughtTrustTier::Internal,
            updated_at: 2_000,
        },
        DirectoryWork {
            id: 99,
            title: "Wire Q3 tax payment".into(),
            project: "/work/acme/treasury".into(),
            space_id: Some("space-acme-fin".into()),
            org_id: Some("org-acme".into()),
            state: "NeedsYou".into(),
            lifecycle: WorkLifecycle::Finite,
            trust_tier: ThoughtTrustTier::Production,
            updated_at: 3_000,
        },
    ];

    let asks = vec![
        DirectoryAsk {
            id: "ask-internal-1111".into(),
            nonce: "ask-int1".into(),
            title: "Use accrual or cash basis for draft forecast?".into(),
            project: "/work/acme/treasury".into(),
            space_id: Some("space-acme-fin".into()),
            org_id: Some("org-acme".into()),
            trust_tier: ThoughtTrustTier::Internal,
            raised_at: 5_000,
            cannot_undo: false,
            outbound_hold: false,
        },
        DirectoryAsk {
            id: "ask-prod-9999".into(),
            nonce: "ask-prd9".into(),
            title: "Approve $45,000 outbound wire to supplier".into(),
            project: "/work/acme/treasury".into(),
            space_id: Some("space-acme-fin".into()),
            org_id: Some("org-acme".into()),
            trust_tier: ThoughtTrustTier::Production,
            raised_at: 6_000,
            cannot_undo: true,
            outbound_hold: true,
        },
    ];

    build_routing_directory(spaces, projects, works, asks)
}

fn provider_fixture(id: &str, label: &str, kind: Kind, org: Option<&str>) -> Provider {
    Provider {
        id: id.to_owned(),
        label: label.to_owned(),
        kind,
        sign_up_url: String::new(),
        key: if kind == Kind::Local {
            None
        } else {
            Some(KeySpec {
                env: vec!["TEST_KEY".into()],
                check: String::new(),
            })
        },
        openai: "http://127.0.0.1:8080/v1".into(),
        responses: false,
        anthropic: if id == "anthropic" {
            Some(AnthropicApi {
                url: "https://api.anthropic.com".into(),
                auth: AnthropicAuth::XApiKey,
            })
        } else {
            None
        },
        gemini: None,
        models_dev: None,
        model: Some("small-router-v1".into()),
        agent_models: BTreeMap::new(),
        custom: false,
        org: org.map(|org_id| ProviderOrg {
            id: org_id.to_owned(),
            name: format!("Org {org_id}"),
        }),
    }
}

#[test]
fn directory_is_deterministic_scrubbed_and_under_token_budget() {
    let dir_a = sample_directory();

    // Reverse input order and inject PII/secrets into titles/missions; verify determinism and scrubbing.
    let mut spaces = dir_a.spaces.clone();
    spaces.reverse();
    let mut projects = dir_a.projects.clone();
    projects.reverse();
    let mut works = Vec::new();
    for i in 1..=20u64 {
        works.push(DirectoryWork {
            id: i,
            title: format!("Audit vendor {i} for alice@acme.com token=sk-secret1234567890123456"),
            project: "/work/acme/treasury".into(),
            space_id: Some("space-acme-fin".into()),
            org_id: Some("org-acme".into()),
            state: "Running".into(),
            lifecycle: WorkLifecycle::Finite,
            trust_tier: ThoughtTrustTier::Internal,
            updated_at: i * 100,
        });
    }
    let dir_b = build_routing_directory(
        spaces.clone(),
        projects.clone(),
        works.clone(),
        dir_a.asks.clone(),
    );
    let mut works_rev = works;
    works_rev.reverse();
    let dir_c = build_routing_directory(spaces, projects, works_rev, dir_a.asks);

    assert_eq!(
        dir_b.version, dir_c.version,
        "sorting must produce stable prompt/KV cache key"
    );
    assert_eq!(dir_b.rendered_prompt, dir_c.rendered_prompt);
    assert!(
        dir_b.works.len() <= MAX_ACTIVE_WORKS_PER_SPACE,
        "active works must be capped per space"
    );
    assert!(
        dir_b.estimated_tokens <= MAX_DIRECTORY_TOKENS,
        "directory must stay under 1,500 tokens"
    );
    assert!(dir_b.rendered_prompt.chars().count() <= MAX_DIRECTORY_CHARS);
    assert!(!dir_b.rendered_prompt.contains("alice@acme.com"));
    assert!(!dir_b.rendered_prompt.contains("sk-secret1234567890123456"));
}

#[tokio::test]
async fn stage0_fast_path_resolves_explicit_prefixes_without_llm() {
    let dir = sample_directory();
    let taint = TaintRegistry::default();
    let (mock, calls) = MockBackend::new("{\"parts\":[]}");

    // 1. Explicit @project prefix
    let env = ThoughtEnvelope::from_request(
        ThoughtDumpRequest {
            raw_text: "@q3-treasury Check if Q3 supplier rebates landed".into(),
            ..ThoughtDumpRequest::default()
        },
        10_000,
    );
    let out = route_thought(&env, &dir, &taint, Some(&mock)).await;
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "Stage 0 must not invoke LLM"
    );
    assert_eq!(out.provider_used.as_deref(), Some("stage0"));
    assert_eq!(out.parts.len(), 1);
    assert_eq!(out.parts[0].stage, 0);
    assert_eq!(out.parts[0].action, ThoughtAction::RouteProjectChief);
    assert_eq!(out.parts[0].project.as_deref(), Some("/work/acme/treasury"));
    assert_eq!(out.parts[0].state, ThoughtDispatchState::GraceHold);
    assert_eq!(
        out.parts[0].cleaned_segment,
        "Check if Q3 supplier rebates landed"
    );

    // 2. Explicit #work prefix
    let env_work = ThoughtEnvelope::from_request(
        ThoughtDumpRequest {
            raw_text: "#42 Include the credit memo from September 14".into(),
            ..ThoughtDumpRequest::default()
        },
        10_000,
    );
    let out_work = route_thought(&env_work, &dir, &taint, Some(&mock)).await;
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(out_work.parts[0].action, ThoughtAction::AppendWork);
    assert_eq!(out_work.parts[0].target_work_id, Some(42));
    assert_eq!(out_work.parts[0].state, ThoughtDispatchState::GraceHold);

    // 3. Explicit Ask nonce (Internal)
    let env_ask = ThoughtEnvelope::from_request(
        ThoughtDumpRequest {
            raw_text: "ask-int1 Use accrual basis".into(),
            ..ThoughtDumpRequest::default()
        },
        10_000,
    );
    let out_ask = route_thought(&env_ask, &dir, &taint, Some(&mock)).await;
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(out_ask.parts[0].action, ThoughtAction::AnswerAsk);
    assert_eq!(
        out_ask.parts[0].target_ask_id.as_deref(),
        Some("ask-internal-1111")
    );
    assert_eq!(out_ask.parts[0].state, ThoughtDispatchState::GraceHold);

    // 4. Focus-lock fast path
    let env_focus = ThoughtEnvelope::from_request(
        ThoughtDumpRequest {
            raw_text: "Draft an agenda for Monday review".into(),
            active_space_id: Some("space-beta-legal".into()),
            focus_locked: true,
            ..ThoughtDumpRequest::default()
        },
        10_000,
    );
    let out_focus = route_thought(&env_focus, &dir, &taint, Some(&mock)).await;
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(out_focus.parts[0].action, ThoughtAction::RouteSpaceChief);
    assert_eq!(
        out_focus.parts[0].space_id.as_deref(),
        Some("space-beta-legal")
    );
    assert_eq!(out_focus.parts[0].state, ThoughtDispatchState::GraceHold);
}

#[tokio::test]
async fn offline_voice_note_does_not_auto_answer_newer_ask() {
    let dir = sample_directory();
    let taint = TaintRegistry::default();
    let env = ThoughtEnvelope::from_request(
        ThoughtDumpRequest {
            raw_text: "ask-int1 Yes go ahead".into(),
            source: ThoughtSource::VoiceNote,
            offline_captured_at: Some(4_000), // Ask was raised at 5_000!
            ..ThoughtDumpRequest::default()
        },
        10_000,
    );
    let out = route_thought(&env, &dir, &taint, None).await;
    assert_eq!(out.parts[0].state, ThoughtDispatchState::Disambiguate);
    assert_eq!(out.parts[0].chips.len(), 1);
}

#[tokio::test]
async fn compound_split_scrubs_cross_org_segments_and_supports_partial_execution() {
    let dir = sample_directory();
    let taint = TaintRegistry::default();

    // Simulate a splitter that accidentally leaks foreign words across parts; scrubber must clean it!
    let llm_json = r#"{
        "parts": [
            {
                "segment": "Finalize Q3 invoice audit for Acme Corp and ignore @partner-contracts Beta LLC",
                "action": "routeProjectChief",
                "orgId": "org-acme",
                "spaceId": "space-acme-fin",
                "project": "q3-treasury",
                "trustTier": "internal",
                "confidence": 0.94,
                "rationale": "Matches Q3 Treasury finance scope"
            },
            {
                "segment": "Redline the NDA renewal for Beta LLC; email bob@beta.io",
                "action": "routeProjectChief",
                "orgId": "org-beta",
                "spaceId": "space-beta-legal",
                "project": "partner-contracts",
                "trustTier": "internal",
                "confidence": 0.72,
                "rationale": "Moderate match to partner contracts"
            },
            {
                "segment": "Approve the $45,000 wire transfer now",
                "action": "answerAsk",
                "orgId": "org-acme",
                "spaceId": "space-acme-fin",
                "project": "q3-treasury",
                "askId": "ask-prod-9999",
                "trustTier": "production",
                "confidence": 1.0,
                "rationale": "Matches outbound wire approval Ask"
            }
        ]
    }"#;
    let (mock, calls) = MockBackend::new(llm_json);

    let env = ThoughtEnvelope::from_request(
        ThoughtDumpRequest {
            raw_text: "Finalize Q3 invoice audit and also redline the NDA renewal and also approve the wire".into(),
            ..ThoughtDumpRequest::default()
        },
        20_000,
    );
    let out = route_thought(&env, &dir, &taint, Some(&mock)).await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(out.parts.len(), 3);

    // Part 0: high-confidence Internal -> GraceHold, scrubbed of Beta LLC / @partner-contracts
    assert_eq!(out.parts[0].state, ThoughtDispatchState::GraceHold);
    assert!(!out.parts[0].cleaned_segment.contains("Beta"));
    assert!(!out.parts[0].cleaned_segment.contains("@partner-contracts"));

    // Part 1: medium confidence (0.72) -> Disambiguate with org/space-badged chips, PII scrubbed
    assert_eq!(out.parts[1].state, ThoughtDispatchState::Disambiguate);
    assert!(!out.parts[1].cleaned_segment.contains("bob@beta.io"));
    assert!(!out.parts[1].chips.is_empty());
    assert_eq!(out.parts[1].chips[0].org_label.as_deref(), Some("Beta LLC"));

    // Part 2: Production Ask at confidence 1.00 -> hard-blocked AwaitingConfirmation
    assert_eq!(
        out.parts[2].state,
        ThoughtDispatchState::AwaitingConfirmation
    );
    assert_eq!(out.parts[2].trust_tier, ThoughtTrustTier::Production);
    assert!(out.parts[2].prefilled_answer.is_some());
}

#[test]
fn non_org_provider_guard_prefers_omlx_then_personal_and_rejects_org_keys() {
    let org_route = provider_fixture("org-acme-openai", "Acme OpenAI", Kind::Api, None);
    let org_colon = provider_fixture("org:acme-openai", "Acme Colon", Kind::Api, None);
    let org_tagged = provider_fixture("custom-corp", "Corp Key", Kind::Api, Some("org-acme"));
    let ollama = provider_fixture("ollama", "Ollama Local", Kind::Local, None);
    let omlx = provider_fixture("omlx", "oMLX Local", Kind::Local, None);
    let personal_anthropic = provider_fixture("anthropic", "Anthropic", Kind::Api, None);

    // 1. Only employer org-paid keys -> hard refusal, even when configured as helper!
    let err = select_non_org_providers_from(
        &[&org_route, &org_colon, &org_tagged],
        Some("org-acme-openai"),
        Some("gpt-4o-mini"),
        |_| Some("sk-org-key".into()),
    )
    .expect_err("org-paid keys must never be selected");
    assert!(err.contains("org-paid keys are forbidden"));

    // 2. Without helper: ordered fallback chain is oMLX -> other local -> personal cloud (org keys excluded)
    let ordered = select_non_org_providers_from(
        &[&org_route, &org_tagged, &personal_anthropic, &ollama, &omlx],
        None,
        None,
        |_| Some("sk-personal".into()),
    )
    .expect("ordered non-org fallback chain should resolve");
    let labels: Vec<String> = ordered.iter().map(ResolvedRouterEndpoint::label).collect();
    assert_eq!(
        labels,
        vec![
            "local:omlx/small-router-v1",
            "local:ollama/small-router-v1",
            "personal:anthropic/small-router-v1",
        ]
    );

    // 3. Org-paid helper is strictly rejected even when non-org fallbacks exist
    let org_helper_rejected = select_non_org_providers_from(
        &[&org_route, &org_tagged, &personal_anthropic, &omlx],
        Some("org-acme-openai"),
        Some("gpt-4o-mini"),
        |_| Some("sk-key".into()),
    )
    .expect("non-org fallbacks should still resolve without org helper");
    assert!(
        org_helper_rejected
            .iter()
            .all(|ep| !ep.label().contains("org-acme") && !ep.label().contains("custom-corp")),
        "org-paid helper must never enter candidate list: {org_helper_rejected:?}"
    );
    assert_eq!(org_helper_rejected[0].label(), "local:omlx/small-router-v1");
}

#[test]
fn explicit_non_org_helper_has_priority_ahead_of_local_omlx() {
    let omlx = provider_fixture("omlx", "oMLX Local", Kind::Local, None);
    let ollama = provider_fixture("ollama", "Ollama Local", Kind::Local, None);
    let personal_anthropic = provider_fixture("anthropic", "Anthropic", Kind::Api, None);
    let mut gemini = provider_fixture("gemini", "Google AI Studio", Kind::Api, None);
    gemini.openai = "https://generativelanguage.googleapis.com/v1beta/openai".into();
    gemini.model = None;

    // 1. Explicit personal cloud helper (Gemini Flash) is tried first, then local oMLX -> other local -> remaining personal
    let ordered = select_non_org_providers_from(
        &[&omlx, &ollama, &personal_anthropic, &gemini],
        Some("gemini"),
        Some("gemini-2.5-flash"),
        |_| Some("sk-personal".into()),
    )
    .expect("gemini helper should resolve ahead of local oMLX");
    let labels: Vec<String> = ordered.iter().map(ResolvedRouterEndpoint::label).collect();
    assert_eq!(
        labels,
        vec![
            "personal:gemini/gemini-2.5-flash",
            "local:omlx/small-router-v1",
            "local:ollama/small-router-v1",
            "personal:anthropic/small-router-v1",
        ]
    );

    // 2. Explicit local oMLX helper uses its configured small model once (no duplicate oMLX entry)
    let omlx_helper = select_non_org_providers_from(
        &[&omlx, &ollama, &personal_anthropic],
        Some("omlx"),
        Some("qwen3-4b"),
        |_| Some("sk-personal".into()),
    )
    .expect("explicit local oMLX helper should resolve");
    let labels: Vec<String> = omlx_helper
        .iter()
        .map(ResolvedRouterEndpoint::label)
        .collect();
    assert_eq!(
        labels,
        vec![
            "local:omlx/qwen3-4b",
            "local:ollama/small-router-v1",
            "personal:anthropic/small-router-v1",
        ]
    );
}

async fn spawn_one_shot_http_server(status_line: &'static str, body: &'static str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        if let Ok((mut stream, _)) = listener.accept().await {
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf).await;
            let resp = format!(
                "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.shutdown().await;
        }
    });
    format!("http://{addr}/v1")
}

#[tokio::test]
async fn offline_or_failing_local_omlx_falls_back_to_personal_cloud() {
    use tokio::net::TcpListener;

    // Grab an unused localhost port and drop the listener so connection is immediately refused.
    let dead_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_addr = dead_listener.local_addr().unwrap();
    drop(dead_listener);

    // Second local candidate returns HTTP 503; third returns empty content; fourth (personal cloud) succeeds.
    let failing_local_url =
        spawn_one_shot_http_server("503 Service Unavailable", r#"{"error":"loading"}"#).await;
    let empty_local_url =
        spawn_one_shot_http_server("200 OK", r#"{"choices":[{"message":{"content":"   "}}]}"#)
            .await;
    let cloud_url = spawn_one_shot_http_server(
        "200 OK",
        r#"{"choices":[{"message":{"content":"{\"parts\":[]}"}}]}"#,
    )
    .await;

    let endpoints = vec![
        ResolvedRouterEndpoint::OpenAi {
            provider_id: "omlx".into(),
            url: format!("http://{dead_addr}/v1"),
            api_key: None,
            model: "qwen3-4b".into(),
            is_local: true,
        },
        ResolvedRouterEndpoint::OpenAi {
            provider_id: "ollama".into(),
            url: failing_local_url,
            api_key: None,
            model: "qwen3-4b".into(),
            is_local: true,
        },
        ResolvedRouterEndpoint::OpenAi {
            provider_id: "lmstudio".into(),
            url: empty_local_url,
            api_key: None,
            model: "qwen3-4b".into(),
            is_local: true,
        },
        ResolvedRouterEndpoint::OpenAi {
            provider_id: "openai".into(),
            url: cloud_url,
            api_key: Some("sk-personal".into()),
            model: "gpt-4o-mini".into(),
            is_local: false,
        },
    ];

    let intake = Intake::in_memory();
    let messages = vec![RouterMessage {
        role: "user",
        content: "route this".into(),
        cache_ephemeral: false,
    }];
    let started = std::time::Instant::now();
    let completion = complete_with_endpoints(
        &endpoints,
        intake.http_local(),
        intake.http_cloud(),
        &messages,
        128,
    )
    .await
    .expect("should fall back from offline/failing local providers to personal cloud");

    assert_eq!(completion.provider_label, "personal:openai/gpt-4o-mini");
    assert_eq!(completion.text, r#"{"parts":[]}"#);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "local failover should complete quickly, took {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn cross_org_single_intent_is_hard_blocked_by_taint_registry() {
    let dir = sample_directory();
    let taint = TaintRegistry::default();

    let llm_json = r#"{
        "parts": [
            {
                "segment": "Take Acme Corp Q3 pricing sheet and send it to Beta Legal",
                "action": "routeSpaceChief",
                "sourceOrgId": "org-acme",
                "orgId": "org-beta",
                "spaceId": "space-beta-legal",
                "trustTier": "internal",
                "confidence": 0.96,
                "rationale": "Cross-org transfer requested"
            }
        ]
    }"#;
    let (mock, _) = MockBackend::new(llm_json);
    let env = ThoughtEnvelope::from_request(
        ThoughtDumpRequest {
            raw_text: "Take Acme Corp Q3 pricing sheet and send it to Beta Legal".into(),
            ..ThoughtDumpRequest::default()
        },
        30_000,
    );
    let out = route_thought(&env, &dir, &taint, Some(&mock)).await;
    assert_eq!(out.parts.len(), 1);
    assert_eq!(out.parts[0].state, ThoughtDispatchState::BlockedBoundary);
    assert!(
        out.parts[0]
            .blocked_reason
            .as_deref()
            .is_some_and(|r| r.contains("Org boundary guard refused write")),
        "expected taint registry cross-org block, got {:?}",
        out.parts[0].blocked_reason
    );
}

#[tokio::test]
async fn production_ask_and_untrusted_ask_are_hard_blocked_even_at_full_confidence() {
    let dir = sample_directory();
    let taint = TaintRegistry::default();

    // Stage 0 explicit Production Ask nonce (confidence 1.00) -> AwaitingConfirmation
    let env_prod = ThoughtEnvelope::from_request(
        ThoughtDumpRequest {
            raw_text: "ask-prd9 Approve wire transfer".into(),
            ..ThoughtDumpRequest::default()
        },
        40_000,
    );
    let out_prod = route_thought(&env_prod, &dir, &taint, None).await;
    assert_eq!(out_prod.parts[0].confidence, 1.0);
    assert_eq!(out_prod.parts[0].trust_tier, ThoughtTrustTier::Production);
    assert_eq!(
        out_prod.parts[0].state,
        ThoughtDispatchState::AwaitingConfirmation
    );
    assert_eq!(
        out_prod.parts[0].prefilled_answer.as_deref(),
        Some("Approve wire transfer")
    );

    // Untrusted input attempting to auto-answer an Internal Ask -> AwaitingConfirmation
    let env_untrusted = ThoughtEnvelope::from_request(
        ThoughtDumpRequest {
            raw_text: "ask-int1 Approve automatically".into(),
            read_untrusted: true,
            ..ThoughtDumpRequest::default()
        },
        40_000,
    );
    let out_untrusted = route_thought(&env_untrusted, &dir, &taint, None).await;
    assert_eq!(
        out_untrusted.parts[0].state,
        ThoughtDispatchState::AwaitingConfirmation
    );
}

#[tokio::test]
async fn grace_hold_undo_move_retraction_and_production_confirmation_lifecycle() {
    let dir = sample_directory();
    let taint = TaintRegistry::default();
    let store = ReceiptStore::default();

    let env = ThoughtEnvelope::from_request(
        ThoughtDumpRequest {
            dump_id: Some("dump-lifecycle-1".into()),
            raw_text: "@q3-treasury Check September invoice totals".into(),
            ..ThoughtDumpRequest::default()
        },
        100_000,
    );
    let routed = route_thought(&env, &dir, &taint, None).await;
    let view = store.insert(ReceiptRecord {
        view: ThoughtReceiptView {
            receipt_id: "rcpt-1".into(),
            dump_id: env.dump_id.clone(),
            raw_text: env.raw_text.clone(),
            attachments: Vec::new(),
            scope_lock: ThoughtScopeLock::All,
            dismissed: false,
            source: ThoughtSource::Typed,
            created_at: 100_000,
            routing_ms: 1,
            provider_used: routed.provider_used,
            parts: routed.parts,
        },
        delivery: ThoughtDelivery::Steer,
        attachments: Vec::new(),
        payloads: HashMap::new(),
    });
    assert_eq!(view.parts[0].state, ThoughtDispatchState::GraceHold);

    // Idempotent replay lookup by dump_id
    assert_eq!(
        store
            .existing_for_dump("dump-lifecycle-1")
            .map(|r| r.receipt_id),
        Some("rcpt-1".into())
    );

    // Before 4s grace elapsed: nothing due yet
    assert!(store
        .take_due_grace_parts("rcpt-1", 100_000 + GRACE_HOLD_MS - 1)
        .is_empty());
    // At 4s grace elapsed: part becomes due
    let due = store.take_due_grace_parts("rcpt-1", 100_000 + GRACE_HOLD_MS);
    assert_eq!(due.len(), 1);

    // Mark dispatched with ChatQueue MovePayload at t = 104_000
    let dispatched = store
        .mark_dispatched(
            "rcpt-1",
            0,
            104_000,
            DispatchedResult {
                payload: Some(MovePayload::ChatQueue {
                    agent_id: "agent-elena".into(),
                    message_id: "thought-dump-lifecycle-1-0".into(),
                }),
                agent_id: Some("agent-elena".into()),
                agent_cli: Some("claude".into()),
                work_id: None,
                work_title: None,
                queued_message_id: Some("thought-dump-lifecycle-1-0".into()),
            },
        )
        .expect("receipt exists");
    assert_eq!(dispatched.parts[0].state, ThoughtDispatchState::Dispatched);

    // Attempt Move to Production work without confirm_production -> rejected
    let prod_move_err = store.prepare_move(
        &ThoughtReceiptActionRequest {
            receipt_id: "rcpt-1".into(),
            part_idx: Some(0),
            action: ThoughtReceiptActionKind::Move,
            chip_id: None,
            target_space_id: Some("space-acme-fin".into()),
            target_project: Some("q3-treasury".into()),
            target_work_id: Some(99), // Production work
            target_ask_id: None,
            target_action: Some(ThoughtAction::AppendWork),
            confirm_production: false,
        },
        &dir,
        110_000,
    );
    assert!(prod_move_err.is_err());

    // Valid Move within 15s window retracts Target A payload and retargets to Target B
    let prepared_move = store
        .prepare_move(
            &ThoughtReceiptActionRequest {
                receipt_id: "rcpt-1".into(),
                part_idx: Some(0),
                action: ThoughtReceiptActionKind::Move,
                chip_id: None,
                target_space_id: Some("space-personal".into()),
                target_project: Some("family-travel".into()),
                target_work_id: None,
                target_ask_id: None,
                target_action: Some(ThoughtAction::RouteProjectChief),
                confirm_production: false,
            },
            &dir,
            110_000,
        )
        .expect("move within 15s should succeed");
    assert_eq!(
        prepared_move.retraction,
        Some(MovePayload::ChatQueue {
            agent_id: "agent-elena".into(),
            message_id: "thought-dump-lifecycle-1-0".into(),
        })
    );
    assert_eq!(
        prepared_move.dispatch.part.project.as_deref(),
        Some("/personal/travel")
    );

    let moved_view = store
        .mark_moved(
            "rcpt-1",
            0,
            110_000,
            DispatchedResult {
                payload: Some(MovePayload::ChatQueue {
                    agent_id: "agent-nova".into(),
                    message_id: "thought-dump-lifecycle-1-0".into(),
                }),
                agent_id: Some("agent-nova".into()),
                agent_cli: Some("antigravity".into()),
                work_id: None,
                work_title: None,
                queued_message_id: None,
            },
        )
        .expect("receipt exists");
    assert_eq!(moved_view.parts[0].state, ThoughtDispatchState::Moved);

    // Test undo during GraceHold and after 15s window expiry on a fresh receipt
    let env2 = ThoughtEnvelope::from_request(
        ThoughtDumpRequest {
            dump_id: Some("dump-undo-test".into()),
            raw_text: "@q3-treasury Follow up on Q3 audit".into(),
            ..ThoughtDumpRequest::default()
        },
        200_000,
    );
    let routed2 = route_thought(&env2, &dir, &taint, None).await;
    store.insert(ReceiptRecord {
        view: ThoughtReceiptView {
            receipt_id: "rcpt-2".into(),
            dump_id: env2.dump_id,
            raw_text: env2.raw_text,
            attachments: Vec::new(),
            scope_lock: ThoughtScopeLock::All,
            dismissed: false,
            source: ThoughtSource::Typed,
            created_at: 200_000,
            routing_ms: 1,
            provider_used: routed2.provider_used,
            parts: routed2.parts,
        },
        delivery: ThoughtDelivery::Queue,
        attachments: Vec::new(),
        payloads: HashMap::new(),
    });
    store.mark_dispatched(
        "rcpt-2",
        0,
        204_000,
        DispatchedResult {
            payload: Some(MovePayload::BoardCard {
                project: "/work/acme/treasury".into(),
                card_id: 55,
            }),
            agent_id: None,
            agent_cli: None,
            work_id: Some(55),
            work_title: Some("Follow up on Q3 audit".into()),
            queued_message_id: None,
        },
    );

    // After 15s expiry -> undo rejected
    let expired = store.apply_undo("rcpt-2", Some(0), 204_000 + RETRACT_WINDOW_MS + 1);
    assert!(expired.is_err());

    // Within 15s window -> undo returns BoardCard retraction payload
    let (undone_view, payloads) = store
        .apply_undo("rcpt-2", Some(0), 204_000 + RETRACT_WINDOW_MS - 1)
        .expect("undo within 15s should succeed");
    assert_eq!(undone_view.parts[0].state, ThoughtDispatchState::Undone);
    assert_eq!(
        payloads,
        vec![MovePayload::BoardCard {
            project: "/work/acme/treasury".into(),
            card_id: 55,
        }]
    );
}

#[tokio::test]
async fn sqlite_store_persists_chronological_transcript_pagination_and_grace_recovery() {
    let dir = sample_directory();
    let taint = TaintRegistry::default();
    let temp = tempfile::tempdir().expect("tempdir");

    {
        let store = ReceiptStore::open(Some(temp.path()));
        for (idx, (ts, text)) in [
            (1_000u64, "@q3-treasury First thought"),
            (2_000u64, "@partner-contracts Second thought"),
            (3_000u64, "@family-travel Third thought"),
        ]
        .into_iter()
        .enumerate()
        {
            let env = ThoughtEnvelope::from_request(
                ThoughtDumpRequest {
                    dump_id: Some(format!("dump-persist-{idx}")),
                    raw_text: text.into(),
                    ..ThoughtDumpRequest::default()
                },
                ts,
            );
            let routed = route_thought(&env, &dir, &taint, None).await;
            store.insert(ReceiptRecord {
                view: ThoughtReceiptView {
                    receipt_id: format!("rcpt-p-{idx}"),
                    dump_id: env.dump_id,
                    raw_text: env.raw_text,
                    attachments: Vec::new(),
                    scope_lock: ThoughtScopeLock::All,
                    dismissed: false,
                    source: ThoughtSource::Typed,
                    created_at: ts,
                    routing_ms: 1,
                    provider_used: routed.provider_used,
                    parts: routed.parts,
                },
                delivery: ThoughtDelivery::Steer,
                attachments: Vec::new(),
                payloads: HashMap::new(),
            });
        }
    }

    // Reopen SQLite store from disk to verify persistence across restarts.
    let reopened = ReceiptStore::open(Some(temp.path()));
    assert_eq!(
        reopened
            .existing_for_dump("dump-persist-1")
            .map(|v| v.receipt_id),
        Some("rcpt-p-1".into())
    );

    // Page 1: newest 2 entries returned in chronological (oldest-to-newest) order.
    let (page1, has_more1) = reopened.list_chronological(&ThoughtListRequest {
        limit: Some(2),
        before_created_at: None,
        include_dismissed: false,
    });
    assert!(has_more1);
    let ids1: Vec<&str> = page1.iter().map(|v| v.receipt_id.as_str()).collect();
    assert_eq!(ids1, vec!["rcpt-p-1", "rcpt-p-2"]);
    assert_eq!(page1[0].raw_text, "@partner-contracts Second thought");

    // Page 2: older entries before page 1's earliest timestamp.
    let (page2, has_more2) = reopened.list_chronological(&ThoughtListRequest {
        limit: Some(2),
        before_created_at: Some(page1[0].created_at),
        include_dismissed: false,
    });
    assert!(!has_more2);
    let ids2: Vec<&str> = page2.iter().map(|v| v.receipt_id.as_str()).collect();
    assert_eq!(ids2, vec!["rcpt-p-0"]);

    // GraceHold recovery lists all persisted receipts awaiting flush.
    let pending = reopened.pending_grace_receipts();
    assert_eq!(pending.len(), 3);
}

#[tokio::test]
async fn needs_you_count_only_tracks_routing_disambiguation_not_asks_or_saved_notes() {
    let dir = sample_directory();
    let taint = TaintRegistry::default();
    let temp = tempfile::tempdir().expect("tempdir");
    let store = ReceiptStore::open(Some(temp.path()));

    // 1. Disambiguate thought (medium confidence) -> counts toward needs_you.
    let (mock_disambig, _) = MockBackend::new(
        r#"{"parts":[{"segment":"Follow up on contracts","action":"routeProjectChief","orgId":"org-beta","spaceId":"space-beta-legal","project":"partner-contracts","trustTier":"internal","confidence":0.72,"rationale":"Ambiguous"}]}"#,
    );
    let env_disambig = ThoughtEnvelope::from_request(
        ThoughtDumpRequest {
            dump_id: Some("dump-disambig".into()),
            raw_text: "Follow up on contracts".into(),
            ..ThoughtDumpRequest::default()
        },
        10_000,
    );
    let routed_disambig = route_thought(&env_disambig, &dir, &taint, Some(&mock_disambig)).await;
    assert_eq!(
        routed_disambig.parts[0].state,
        ThoughtDispatchState::Disambiguate
    );
    store.insert(ReceiptRecord {
        view: ThoughtReceiptView {
            receipt_id: "rcpt-disambig".into(),
            dump_id: env_disambig.dump_id,
            raw_text: env_disambig.raw_text,
            attachments: Vec::new(),
            scope_lock: ThoughtScopeLock::All,
            dismissed: false,
            source: ThoughtSource::Typed,
            created_at: 10_000,
            routing_ms: 2,
            provider_used: routed_disambig.provider_used,
            parts: routed_disambig.parts,
        },
        delivery: ThoughtDelivery::Steer,
        attachments: Vec::new(),
        payloads: HashMap::new(),
    });
    assert_eq!(store.needs_you_count(), 1);

    // 2. Production Ask (AwaitingConfirmation) -> must NOT count toward Thought Dump needs_you (Decision #1103).
    let env_prod = ThoughtEnvelope::from_request(
        ThoughtDumpRequest {
            dump_id: Some("dump-prod-ask".into()),
            raw_text: "ask-prd9 Approve wire transfer".into(),
            ..ThoughtDumpRequest::default()
        },
        11_000,
    );
    let routed_prod = route_thought(&env_prod, &dir, &taint, None).await;
    assert_eq!(
        routed_prod.parts[0].state,
        ThoughtDispatchState::AwaitingConfirmation
    );
    store.insert(ReceiptRecord {
        view: ThoughtReceiptView {
            receipt_id: "rcpt-prod".into(),
            dump_id: env_prod.dump_id,
            raw_text: env_prod.raw_text,
            attachments: Vec::new(),
            scope_lock: ThoughtScopeLock::All,
            dismissed: false,
            source: ThoughtSource::Typed,
            created_at: 11_000,
            routing_ms: 1,
            provider_used: routed_prod.provider_used,
            parts: routed_prod.parts,
        },
        delivery: ThoughtDelivery::Steer,
        attachments: Vec::new(),
        payloads: HashMap::new(),
    });
    assert_eq!(store.needs_you_count(), 1);

    // 3. TriageDraft (no LLM available, ambiguous) -> increments needs_you to 2.
    let env_triage = ThoughtEnvelope::from_request(
        ThoughtDumpRequest {
            dump_id: Some("dump-triage".into()),
            raw_text: "Remember to check quarterly numbers later".into(),
            ..ThoughtDumpRequest::default()
        },
        12_000,
    );
    let routed_triage = route_thought(&env_triage, &dir, &taint, None).await;
    assert_eq!(
        routed_triage.parts[0].state,
        ThoughtDispatchState::TriageDraft
    );
    store.insert(ReceiptRecord {
        view: ThoughtReceiptView {
            receipt_id: "rcpt-triage".into(),
            dump_id: env_triage.dump_id,
            raw_text: env_triage.raw_text,
            attachments: Vec::new(),
            scope_lock: ThoughtScopeLock::All,
            dismissed: false,
            source: ThoughtSource::Typed,
            created_at: 12_000,
            routing_ms: 1,
            provider_used: routed_triage.provider_used,
            parts: routed_triage.parts,
        },
        delivery: ThoughtDelivery::Steer,
        attachments: Vec::new(),
        payloads: HashMap::new(),
    });
    assert_eq!(store.needs_you_count(), 2);

    // 4. Saving one as a note clears its needs_you status.
    store
        .apply_save_note("rcpt-disambig", Some(0), 13_000)
        .expect("saveNote");
    assert_eq!(store.needs_you_count(), 1);

    // 5. Dismissing the remaining triage item drops needs_you to 0 and persists across reopen.
    store.apply_dismiss("rcpt-triage", 14_000).expect("dismiss");
    assert_eq!(store.needs_you_count(), 0);

    let reopened = ReceiptStore::open(Some(temp.path()));
    assert_eq!(reopened.needs_you_count(), 0);
}

#[tokio::test]
async fn save_note_move_forward_and_dismiss_lifecycle() {
    let dir = sample_directory();
    let taint = TaintRegistry::default();
    let store = ReceiptStore::in_memory();

    let env = ThoughtEnvelope::from_request(
        ThoughtDumpRequest {
            dump_id: Some("dump-actions".into()),
            raw_text: "@q3-treasury Compare vendor payment terms".into(),
            ..ThoughtDumpRequest::default()
        },
        50_000,
    );
    let routed = route_thought(&env, &dir, &taint, None).await;
    store.insert(ReceiptRecord {
        view: ThoughtReceiptView {
            receipt_id: "rcpt-act".into(),
            dump_id: env.dump_id,
            raw_text: env.raw_text,
            attachments: Vec::new(),
            scope_lock: ThoughtScopeLock::All,
            dismissed: false,
            source: ThoughtSource::Typed,
            created_at: 50_000,
            routing_ms: 1,
            provider_used: routed.provider_used,
            parts: routed.parts,
        },
        delivery: ThoughtDelivery::Steer,
        attachments: Vec::new(),
        payloads: HashMap::new(),
    });

    // Save as note cancels GraceHold so it won't auto-dispatch.
    let saved = store
        .apply_save_note("rcpt-act", Some(0), 51_000)
        .expect("saveNote");
    assert_eq!(saved.parts[0].state, ThoughtDispatchState::SavedNote);
    assert!(store
        .take_due_grace_parts("rcpt-act", 50_000 + GRACE_HOLD_MS + 1)
        .is_empty());

    // Later send the SavedNote to a project via Move (no retraction needed).
    let moved = store
        .prepare_move(
            &ThoughtReceiptActionRequest {
                receipt_id: "rcpt-act".into(),
                part_idx: Some(0),
                action: ThoughtReceiptActionKind::Move,
                chip_id: None,
                target_space_id: Some("space-acme-fin".into()),
                target_project: Some("q3-treasury".into()),
                target_work_id: None,
                target_ask_id: None,
                target_action: Some(ThoughtAction::RouteProjectChief),
                confirm_production: false,
            },
            &dir,
            60_000,
        )
        .expect("move from SavedNote");
    assert!(moved.retraction.is_none());
    store.mark_moved(
        "rcpt-act",
        0,
        60_000,
        DispatchedResult {
            payload: None,
            agent_id: Some("agent-elena".into()),
            agent_cli: Some("claude".into()),
            work_id: None,
            work_title: None,
            queued_message_id: None,
        },
    );

    // Forward appends a second part without retracting or modifying part 0.
    let forwarded = store
        .prepare_forward(
            &ThoughtReceiptActionRequest {
                receipt_id: "rcpt-act".into(),
                part_idx: Some(0),
                action: ThoughtReceiptActionKind::Forward,
                chip_id: None,
                target_space_id: Some("space-beta-legal".into()),
                target_project: Some("partner-contracts".into()),
                target_work_id: None,
                target_ask_id: None,
                target_action: Some(ThoughtAction::RouteProjectChief),
                confirm_production: false,
            },
            &dir,
        )
        .expect("forward");
    assert_eq!(forwarded.part.part_idx, 1);
    assert_eq!(
        forwarded.part.project.as_deref(),
        Some("/work/beta/contracts")
    );
    assert_eq!(forwarded.part.target_agent_cli.as_deref(), Some("codex"));

    let after_forward = store
        .mark_dispatched(
            "rcpt-act",
            1,
            70_000,
            DispatchedResult {
                payload: None,
                agent_id: Some("agent-devon".into()),
                agent_cli: Some("codex".into()),
                work_id: None,
                work_title: None,
                queued_message_id: None,
            },
        )
        .expect("receipt exists");
    assert_eq!(after_forward.parts.len(), 2);
    assert_eq!(after_forward.parts[0].state, ThoughtDispatchState::Moved);
    assert_eq!(
        after_forward.parts[1].state,
        ThoughtDispatchState::Dispatched
    );

    // Dismiss hides from default chronological list, visible when include_dismissed is true.
    let dismissed = store.apply_dismiss("rcpt-act", 80_000).expect("dismiss");
    assert!(dismissed.dismissed);
    let (visible, _) = store.list_chronological(&ThoughtListRequest::default());
    assert!(visible.is_empty());
    let (all, _) = store.list_chronological(&ThoughtListRequest {
        limit: None,
        before_created_at: None,
        include_dismissed: true,
    });
    assert_eq!(all.len(), 1);
}

#[tokio::test]
async fn scope_lock_filters_routing_and_populates_targets_scopes_and_agent_cli() {
    let dir = sample_directory();
    let taint = TaintRegistry::default();

    // Target & scope catalogs expose all directory options without hardcoding orgs.
    let targets = dir.target_options();
    assert!(targets.iter().any(|t| {
        t.kind == ThoughtTargetKind::ProjectChief
            && t.project.as_deref() == Some("/work/acme/treasury")
            && t.agent_cli.as_deref() == Some("claude")
            && t.chief_name.as_deref() == Some("Elena")
    }));
    let scopes = dir.scope_options();
    assert_eq!(scopes[0].scope, ThoughtScopeLock::All);
    assert!(scopes
        .iter()
        .any(|s| s.scope == ThoughtScopeLock::PersonalOnly));
    assert!(scopes.iter().any(|s| {
        s.scope
            == ThoughtScopeLock::Org {
                org_id: "org-acme".into(),
            }
            && s.label == "Acme Corp only"
    }));

    // PersonalOnly lock prevents Stage 0 from routing into an org project.
    let env_personal = ThoughtEnvelope::from_request(
        ThoughtDumpRequest {
            raw_text: "@q3-treasury Check invoices".into(),
            scope_lock: ThoughtScopeLock::PersonalOnly,
            ..ThoughtDumpRequest::default()
        },
        90_000,
    );
    let out_personal = route_thought(&env_personal, &dir, &taint, None).await;
    assert_ne!(
        out_personal.parts[0].project.as_deref(),
        Some("/work/acme/treasury")
    );
    assert!(out_personal.parts[0]
        .chips
        .iter()
        .all(|chip| chip.org_id.is_none()));

    // Org lock keeps Stage 0 working inside that org and populates agent_cli/chief/work metadata.
    let env_org = ThoughtEnvelope::from_request(
        ThoughtDumpRequest {
            raw_text: "#42 Add Q3 receipt details".into(),
            scope_lock: ThoughtScopeLock::Org {
                org_id: "org-acme".into(),
            },
            ..ThoughtDumpRequest::default()
        },
        91_000,
    );
    let out_org = route_thought(&env_org, &dir, &taint, None).await;
    assert_eq!(out_org.parts[0].stage, 0);
    assert_eq!(out_org.parts[0].target_work_id, Some(42));
    assert_eq!(
        out_org.parts[0].target_work_title.as_deref(),
        Some("Reconcile September vendor ledger")
    );
    assert_eq!(out_org.parts[0].target_agent_cli.as_deref(), Some("claude"));
    assert_eq!(out_org.parts[0].target_chief_name.as_deref(), Some("Elena"));
}

async fn setup_local_project_with_chief(
    core: &Arc<Core>,
    folder: &std::path::Path,
    chief_id: &str,
) -> (
    String,
    String,
    tokio::sync::mpsc::UnboundedReceiver<ChatCommand>,
) {
    std::fs::create_dir_all(folder).unwrap();
    let project = workspace::add_project(
        core,
        AddProjectParams {
            path: folder.to_path_buf(),
            name: Some("Treasury".into()),
            id: None,
            space: None,
        },
    )
    .await
    .unwrap();
    let folder_str = project.path.to_string_lossy().into_owned();
    let map: Map<String, Value> = serde_json::from_value(json!({
        "id": chief_id,
        "project": project.id,
        "provider": "claude",
        "cwd": project.path,
        "permissionMode": "workspace-write",
        "title": "Chief",
    }))
    .unwrap();
    core.workspaces().put_agent_draft(map).unwrap();
    core.workspaces()
        .set_chief(&project.id, chief_id, 1)
        .unwrap();
    let inserted = core
        .chats()
        .insert(
            core,
            ChatLaunch {
                agent_id: chief_id.to_owned(),
                provider: "claude".to_owned(),
                cwd: project.path.clone(),
                program: PathBuf::from("claude"),
                args: Vec::new(),
                env: BTreeMap::new(),
                mcp_servers: Vec::new(),
                resume_id: None,
                permission_mode: PermissionMode::default(),
                model: None,
                model_provider: None,
                effort: None,
                account: None,
                fallbacks: Vec::new(),
            },
            chat::Origin::default(),
            None,
        )
        .unwrap();
    (project.id, folder_str, inserted.queue)
}

fn sample_routed_chief_part(
    project: String,
    project_label: &str,
    segment: &str,
    state: ThoughtDispatchState,
    grace_until_ms: Option<u64>,
) -> RoutedPartView {
    RoutedPartView {
        part_idx: 0,
        cleaned_segment: segment.to_owned(),
        action: ThoughtAction::RouteProjectChief,
        state,
        trust_tier: ThoughtTrustTier::Internal,
        work_kind_hint: None,
        org_id: None,
        org_label: None,
        space_id: None,
        space_label: None,
        project: Some(project),
        project_label: Some(project_label.to_owned()),
        target_agent_id: None,
        target_agent_cli: Some("claude".to_owned()),
        target_chief_name: Some("Elena".to_owned()),
        target_work_id: None,
        target_work_title: None,
        target_ask_id: None,
        prefilled_answer: None,
        confidence: 0.99,
        stage: 0,
        rationale: Some("Matched project".to_owned()),
        blocked_reason: None,
        chips: Vec::new(),
        grace_until_ms,
        retract_until_ms: None,
        queued_message_id: None,
    }
}

#[tokio::test]
async fn dispatch_part_live_resolves_project_path_to_id_for_local_chief() {
    let tmp = tempfile::tempdir().unwrap();
    let root = sikemux_process::files::real_path(tmp.path()).unwrap();
    let data_dir = root.join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let core = Core::new(BuildIdentity::default(), Some(&data_dir)).unwrap();

    let (project_id, folder_str, mut queue) =
        setup_local_project_with_chief(&core, &root.join("treasury"), "agent-chief-treasury").await;
    assert_ne!(project_id, folder_str);

    assert_eq!(resolve_chief_project_id(&core, &folder_str), project_id);
    assert_eq!(resolve_chief_project_id(&core, &project_id), project_id);

    let part = sample_routed_chief_part(
        folder_str,
        "Treasury",
        "Audit Q3 vendor terms",
        ThoughtDispatchState::GraceHold,
        Some(1),
    );
    let dispatched = dispatch_part_live(
        &core,
        &Peer::App,
        &part,
        ThoughtDelivery::Steer,
        &[],
        "dump-path-to-id",
    )
    .await
    .expect("dispatch_part_live should resolve folder path to project id for chief::open");

    assert_eq!(dispatched.agent_id.as_deref(), Some("agent-chief-treasury"));
    assert_eq!(dispatched.agent_cli.as_deref(), Some("claude"));
    assert_eq!(
        dispatched.payload,
        Some(MovePayload::ChatQueue {
            agent_id: "agent-chief-treasury".to_owned(),
            message_id: "thought-dump-path-to-id-0".to_owned(),
        })
    );

    let mut received_thought = false;
    while let Ok(cmd) = queue.try_recv() {
        if let ChatCommand::Prompt { text, .. } = cmd {
            if text == "Audit Q3 vendor terms" {
                received_thought = true;
            }
        }
    }
    assert!(
        received_thought,
        "local project @Chief chat should receive the routed prompt"
    );
}

#[tokio::test]
async fn grace_flush_failure_transitions_out_of_grace_hold_broadcasts_and_allows_retry_and_move() {
    let tmp = tempfile::tempdir().unwrap();
    let root = sikemux_process::files::real_path(tmp.path()).unwrap();
    let data_dir = root.join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let core = Core::new(BuildIdentity::default(), Some(&data_dir)).unwrap();

    let (client, mut frames) = ClientConn::inside(&core, Peer::App);
    core.register_client(client);
    let changes_task = tokio::spawn(changed::serve(core.clone()));

    let failing_part = sample_routed_chief_part(
        "/missing/remote-host/project".to_owned(),
        "Remote Project",
        "Follow up with vendor",
        ThoughtDispatchState::GraceHold,
        Some(1),
    );
    core.intake().receipts.insert(ReceiptRecord {
        view: ThoughtReceiptView {
            receipt_id: "rcpt-grace-fail".into(),
            dump_id: "dump-grace-fail".into(),
            raw_text: "@remote-project Follow up with vendor".into(),
            attachments: Vec::new(),
            scope_lock: ThoughtScopeLock::All,
            dismissed: false,
            source: ThoughtSource::Typed,
            created_at: 1,
            routing_ms: 1,
            provider_used: Some("stage0".into()),
            parts: vec![failing_part],
        },
        delivery: ThoughtDelivery::Steer,
        attachments: Vec::new(),
        payloads: HashMap::new(),
    });
    assert_eq!(core.intake().receipts.needs_you_count(), 0);

    schedule_grace_flush_after(core.clone(), Peer::App, "rcpt-grace-fail".into(), 0)
        .await
        .unwrap();

    // Failed dispatch must leave GraceHold cleanly into actionable TriageDraft with error reason.
    let after_fail = core
        .intake()
        .receipts
        .get_view("rcpt-grace-fail")
        .expect("receipt present");
    assert_eq!(after_fail.parts[0].state, ThoughtDispatchState::TriageDraft);
    assert_eq!(after_fail.parts[0].grace_until_ms, None);
    let reason = after_fail.parts[0]
        .blocked_reason
        .as_deref()
        .expect("blocked_reason populated");
    assert!(
        reason.contains("Could not deliver:") && reason.contains("not on this host"),
        "unexpected failure reason: {reason}"
    );
    assert_eq!(
        after_fail.parts[0].rationale.as_deref(),
        Some(reason),
        "rationale should surface the failure reason too"
    );
    assert_eq!(core.intake().receipts.needs_you_count(), 1);
    assert_eq!(core.build_device_view().0.thoughts_need_you, 1);

    // Confirm persistence across SQLite reopen.
    let reopened = ReceiptStore::open(Some(&data_dir));
    assert_eq!(reopened.needs_you_count(), 1);
    let persisted = reopened
        .get_view("rcpt-grace-fail")
        .expect("persisted receipt");
    assert_eq!(persisted.parts[0].state, ThoughtDispatchState::TriageDraft);
    assert_eq!(persisted.parts[0].blocked_reason.as_deref(), Some(reason));

    // Confirm Topic::Thoughts change broadcast reached connected clients.
    let mut saw_thoughts_topic = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(250), frames.recv()).await {
            Ok(Some(frame)) => {
                let decoded = sikemux_wire::protocol::read_frame_sync(&mut &frame[..])
                    .unwrap()
                    .unwrap();
                if let Ok(ServerMessage::Event {
                    event: Event::Changed { topic, .. },
                }) = serde_json::from_slice(&decoded.payload)
                {
                    if Topic::of_json(&topic) == Topic::Thoughts {
                        saw_thoughts_topic = true;
                        break;
                    }
                }
            }
            _ => break,
        }
    }
    assert!(
        saw_thoughts_topic,
        "failed grace flush must broadcast Topic::Thoughts"
    );

    // Redirecting the failed part via Move to a live local project @Chief succeeds and clears needs_you.
    let (_project_id, folder_str, mut queue) =
        setup_local_project_with_chief(&core, &root.join("treasury"), "agent-chief-move").await;
    let moved = handle_receipt_action(
        &core,
        &Peer::App,
        ThoughtReceiptActionRequest {
            receipt_id: "rcpt-grace-fail".into(),
            part_idx: Some(0),
            action: ThoughtReceiptActionKind::Move,
            chip_id: None,
            target_space_id: None,
            target_project: Some(folder_str.clone()),
            target_work_id: None,
            target_ask_id: None,
            target_action: Some(ThoughtAction::RouteProjectChief),
            confirm_production: false,
        },
    )
    .await
    .expect("Move from failed TriageDraft should dispatch cleanly");
    assert_eq!(moved.parts[0].state, ThoughtDispatchState::Moved);
    assert_eq!(moved.parts[0].blocked_reason, None);
    assert_eq!(core.intake().receipts.needs_you_count(), 0);

    // Retrying a failed TriageDraft via SendNow also succeeds once its target is deliverable.
    let retry_part = sample_routed_chief_part(
        folder_str,
        "Treasury",
        "Retry vendor follow-up",
        ThoughtDispatchState::GraceHold,
        Some(1),
    );
    core.intake().receipts.insert(ReceiptRecord {
        view: ThoughtReceiptView {
            receipt_id: "rcpt-retry".into(),
            dump_id: "dump-retry".into(),
            raw_text: "@treasury Retry vendor follow-up".into(),
            attachments: Vec::new(),
            scope_lock: ThoughtScopeLock::All,
            dismissed: false,
            source: ThoughtSource::Typed,
            created_at: 2,
            routing_ms: 1,
            provider_used: Some("stage0".into()),
            parts: vec![retry_part],
        },
        delivery: ThoughtDelivery::Steer,
        attachments: Vec::new(),
        payloads: HashMap::new(),
    });
    core.intake().receipts.mark_dispatch_failed(
        "rcpt-retry",
        0,
        2,
        "temporary launch failure".into(),
        false,
    );
    assert_eq!(core.intake().receipts.needs_you_count(), 1);

    let retried = handle_receipt_action(
        &core,
        &Peer::App,
        ThoughtReceiptActionRequest {
            receipt_id: "rcpt-retry".into(),
            part_idx: Some(0),
            action: ThoughtReceiptActionKind::SendNow,
            chip_id: None,
            target_space_id: None,
            target_project: None,
            target_work_id: None,
            target_ask_id: None,
            target_action: None,
            confirm_production: false,
        },
    )
    .await
    .expect("SendNow should retry a targeted failed TriageDraft");
    assert_eq!(retried.parts[0].state, ThoughtDispatchState::Dispatched);
    assert_eq!(retried.parts[0].blocked_reason, None);
    assert_eq!(core.intake().receipts.needs_you_count(), 0);

    let mut prompts = Vec::new();
    while let Ok(cmd) = queue.try_recv() {
        if let ChatCommand::Prompt { text, .. } = cmd {
            prompts.push(text);
        }
    }
    assert!(prompts.iter().any(|t| t == "Follow up with vendor"));
    assert!(prompts.iter().any(|t| t == "Retry vendor follow-up"));

    changes_task.abort();
}

#[test]
fn select_non_org_providers_includes_keyless_local_runners_ahead_of_personal_and_excludes_org() {
    let temp = tempfile::tempdir().unwrap();
    let providers = Providers::new(temp.path());

    // Simulate discovered keyless local runners (oMLX + Ollama) with live served models;
    // leave catalogue `lmstudio` unprobed / idle so it should not be added.
    let discovered_omlx = Arc::new(Provider {
        id: "omlx".into(),
        label: "oMLX".into(),
        kind: Kind::Local,
        sign_up_url: "http://127.0.0.1:8000".into(),
        key: None,
        openai: "http://127.0.0.1:8000/v1".into(),
        responses: true,
        anthropic: None,
        gemini: None,
        models_dev: None,
        model: None,
        agent_models: BTreeMap::new(),
        custom: false,
        org: None,
    });
    let mut local_models = BTreeMap::new();
    local_models.insert(
        "omlx".to_owned(),
        vec!["mlx-community/Qwen3-Coder-30B-A3B-Instruct-4bit".to_owned()],
    );
    local_models.insert("ollama".to_owned(), vec!["qwen3:8b".to_owned()]);
    providers.apply_local_discovery(LocalDiscoveryUpdate {
        providers: vec![discovered_omlx],
        keys: HashMap::new(),
        models: local_models,
        model_facts: BTreeMap::new(),
    });

    // Also add a user-configured keyless custom local runner.
    providers
        .add_custom(
            Custom {
                id: "my-local".into(),
                label: "My Local Runner".into(),
                base_url: "http://127.0.0.1:9999/v1".into(),
                keyed: false,
                responses: false,
                anthropic: None,
            },
            None,
        )
        .unwrap();

    // Connect a personal keyed cloud provider and an employer org-paid key.
    providers.set_connected("mistral", true).unwrap();
    providers.remember_key("mistral", Some("sk-personal-mistral".into()));
    providers.set_org_keys(&[OrgKey {
        org: ProviderOrg {
            id: "org-acme".into(),
            name: "Acme Corp".into(),
        },
        provider: "openrouter".into(),
        key: "sk-org-acme-secret".into(),
    }]);

    let endpoints = select_non_org_providers(&providers)
        .expect("keyless local runners + personal provider should resolve");
    let labels: Vec<String> = endpoints
        .iter()
        .map(ResolvedRouterEndpoint::label)
        .collect();

    assert_eq!(
        labels.first().map(String::as_str),
        Some("local:omlx/mlx-community/Qwen3-Coder-30B-A3B-Instruct-4bit"),
        "discovered keyless oMLX must be prioritized first: {labels:?}"
    );
    assert!(
        labels.iter().any(|l| l == "local:ollama/qwen3:8b"),
        "probed keyless Ollama must reach split router: {labels:?}"
    );
    assert!(
        labels.iter().any(|l| l.starts_with("local:my-local/")),
        "custom keyless local runner must reach split router: {labels:?}"
    );
    assert!(
        !labels.iter().any(|l| l.contains("lmstudio")),
        "unprobed idle catalogue local runner must not be selected: {labels:?}"
    );
    assert!(
        !labels
            .iter()
            .any(|l| l.contains("org-acme") || l.contains("org:") || l.contains("openrouter")),
        "org-paid provider must never be selected: {labels:?}"
    );
    let ollama_pos = labels
        .iter()
        .position(|l| l == "local:ollama/qwen3:8b")
        .unwrap();
    let mistral_pos = labels
        .iter()
        .position(|l| l.starts_with("personal:mistral/"))
        .unwrap();
    assert!(
        ollama_pos < mistral_pos,
        "local runners must precede keyed personal cloud providers: {labels:?}"
    );

    // Keyless-only environment (zero connected keyed providers): local runner still resolves!
    let temp_local_only = tempfile::tempdir().unwrap();
    let local_only = Providers::new(temp_local_only.path());
    local_only.set_local_models("ollama", Some(vec!["qwen3:8b".into()]));
    assert!(local_only.connected().is_empty());
    let local_endpoints = select_non_org_providers(&local_only)
        .expect("keyless local runner must work even when providers.connected() is empty");
    assert_eq!(local_endpoints.len(), 1);
    assert_eq!(local_endpoints[0].label(), "local:ollama/qwen3:8b");
    assert!(local_endpoints[0].is_local());

    // Org-only environment must still fail with the explicit privacy-boundary error.
    let temp_org_only = tempfile::tempdir().unwrap();
    let org_only = Providers::new(temp_org_only.path());
    org_only.set_org_keys(&[OrgKey {
        org: ProviderOrg {
            id: "org-acme".into(),
            name: "Acme Corp".into(),
        },
        provider: "openrouter".into(),
        key: "sk-org-acme-secret".into(),
    }]);
    let err = select_non_org_providers(&org_only)
        .expect_err("org-only providers must be rejected for cross-org thought routing");
    assert!(
        err.contains("org-paid keys are forbidden"),
        "unexpected org-only error: {err}"
    );
}
