//! Unified Voice Core Engine shared by Desktop (Mac) and Mobile (iOS/Android) clients.
//!
//! Architecture (Decision #1063):
//! - One core engine owns provider config, active-session glossary extraction, Wispr-grade
//!   dictation + fast contextual polish, and the Live Duet sideband delegation bridge to `@Chief`.
//! - Clients (Mac GPUI, iOS SwiftUI, Android Compose) only capture/play audio and call these
//!   append-only JSON RPCs; native mobile OS speech recognizers are gone.
//! - Zero new Cargo dependencies (reuses `reqwest`, `tokio-rustls`/`aws-lc-rs`, `base64`, `url`).

pub mod bridge;
pub mod config;
pub mod glossary;
pub mod polish;

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::Duration;

use sikemux_calls::voice::{
    VoiceConfigSetParams, VoiceDictationAudioParams, VoiceDictationStartParams,
    VoiceDictationStopParams, VoiceDuetStartParams, VoiceDuetStopParams, VoiceDuetUpdateParams,
};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::voice::{
    VoiceAudioEncoding, VoiceCallPhase, VoiceCallSnapshot, VoiceConfigView,
    VoiceDictationChunkResult, VoiceDictationResult, VoiceDictationSession, VoiceDuetSession,
    VoiceDuetStopResult, VoiceDuetTool,
};

use crate::server::kept::Kept;
use crate::server::part::Part;
use crate::server::parts::Parts;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::{chief, Core, CoreError, CoreResult};

pub use config::{ManagedVoiceEdge, VoiceConfig, VoiceProviderKeys};
pub use glossary::SessionGlossary;

use bridge::DuetSessionState;
use config::{local_parakeet_available, VoiceProviderRegistry};
use polish::{DictationSessionState, DEFAULT_CHANNELS, DEFAULT_SAMPLE_RATE_HZ};

const CONFIG_FILE: &str = "voice-config.json";

pub(crate) struct Voice {
    kept: Kept,
    config: Mutex<VoiceConfig>,
    edge: RwLock<Option<Arc<dyn ManagedVoiceEdge>>>,
    http: OnceLock<reqwest::Client>,
    dictation: Mutex<HashMap<String, DictationSessionState>>,
    duet: Mutex<HashMap<String, DuetSessionState>>,
    active_call: Mutex<Option<VoiceCallSnapshot>>,
}

impl Voice {
    pub(crate) fn new(data_dir: Option<&Path>) -> Self {
        let kept = Kept::new(data_dir, CONFIG_FILE);
        let config: VoiceConfig = kept.load();
        Self {
            kept,
            config: Mutex::new(config),
            edge: RwLock::new(None),
            http: OnceLock::new(),
            dictation: Mutex::new(HashMap::new()),
            duet: Mutex::new(HashMap::new()),
            active_call: Mutex::new(None),
        }
    }

    pub(crate) fn active_call(&self) -> Option<VoiceCallSnapshot> {
        self.active_call.locked().clone()
    }

    pub fn set_managed_edge(&self, edge: Arc<dyn ManagedVoiceEdge>) {
        if let Ok(mut guard) = self.edge.write() {
            *guard = Some(edge);
        }
    }

    pub(crate) fn managed_edge(&self) -> Option<Arc<dyn ManagedVoiceEdge>> {
        self.edge.read().ok().and_then(|guard| guard.clone())
    }

    pub(crate) fn http(&self) -> &reqwest::Client {
        self.http.get_or_init(|| {
            let _ = tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().install_default();
            reqwest::Client::builder()
                .timeout(Duration::from_secs(20))
                .build()
                .unwrap_or_else(|_| reqwest::Client::new())
        })
    }

    fn config_snapshot(&self) -> VoiceConfig {
        self.config.locked().clone()
    }
}

impl Part for Voice {
    fn flush(&self) {
        self.kept.flush();
    }
}

/// Installs the `sikemux-ee` Managed Voice Edge hook on a running `Core`.
pub fn set_managed_edge(core: &Core, edge: Arc<dyn ManagedVoiceEdge>) {
    core.voice().set_managed_edge(edge);
}

pub(crate) fn config_get(core: &Core) -> VoiceConfigView {
    let edge = core.voice().managed_edge();
    core.voice().config.locked().to_view(edge.as_ref())
}

pub(crate) fn config_set(core: &Core, params: VoiceConfigSetParams) -> CoreResult<VoiceConfigView> {
    let edge = core.voice().managed_edge();
    let (view, prepared) = {
        let mut guard = core.voice().config.locked();
        guard.apply_update(params).map_err(CoreError::from)?;
        let view = guard.to_view(edge.as_ref());
        let prepared = core.voice().kept.prepare(&*guard);
        (view, prepared)
    };
    if let Some(prepared) = prepared {
        prepared.write_blocking();
    }
    Ok(view)
}

pub(crate) fn dictation_start(
    core: &Core,
    params: Option<VoiceDictationStartParams>,
) -> CoreResult<VoiceDictationSession> {
    let params = params.unwrap_or_default();
    let cfg = core.voice().config_snapshot();
    let edge = core.voice().managed_edge();
    let secrets = cfg.resolve_secrets(edge.as_ref());
    let parakeet_ready = local_parakeet_available(cfg.local_mac_fallback);

    let provider = VoiceProviderRegistry::resolve_dictation(
        cfg.dictation_provider,
        params.provider,
        &secrets,
        parakeet_ready,
    );
    let polish_enabled = params.polish.unwrap_or(cfg.polish_enabled);
    let polish_provider =
        VoiceProviderRegistry::resolve_polish(cfg.polish_provider, polish_enabled, &secrets);
    let sample_rate_hz = params.sample_rate_hz.unwrap_or(DEFAULT_SAMPLE_RATE_HZ);
    let channels = params.channels.unwrap_or(DEFAULT_CHANNELS).max(1);
    let encoding = params.encoding.unwrap_or(VoiceAudioEncoding::Pcm16le);
    let locale = params.locale.or(cfg.locale);
    let glossary = SessionGlossary::extract(
        core,
        params.project.as_deref(),
        params.agent_id.as_deref(),
        &params.extra_terms,
    );

    let session_id = format!("vd-{}", uuid::Uuid::new_v4().simple());
    let started_at = epoch_ms();
    let view = VoiceDictationSession {
        session_id: session_id.clone(),
        provider,
        polish_provider,
        sample_rate_hz,
        channels,
        encoding,
        glossary: glossary.to_view(),
        started_at,
    };

    let state = DictationSessionState {
        session_id: session_id.clone(),
        provider,
        polish_provider,
        sample_rate_hz,
        channels,
        encoding,
        locale,
        polish_enabled,
        glossary,
        started_at,
        audio_bytes: Vec::new(),
        last_sequence: 0,
        partial_hints: Vec::new(),
    };

    core.voice().dictation.locked().insert(session_id, state);
    Ok(view)
}

pub(crate) fn dictation_audio(
    core: &Core,
    params: VoiceDictationAudioParams,
) -> CoreResult<VoiceDictationChunkResult> {
    let mut sessions = core.voice().dictation.locked();
    let session = sessions.get_mut(&params.session_id).ok_or_else(|| {
        CoreError::from(format!("unknown dictation session {}", params.session_id))
    })?;
    let (bytes_accepted, duration_ms) = session
        .append_chunk(
            &params.audio_base64,
            params.sequence,
            params.transcript_hint.clone(),
        )
        .map_err(CoreError::from)?;
    let partial_text = if session.partial_hints.is_empty() {
        None
    } else {
        Some(session.partial_hints.join(" "))
    };
    Ok(VoiceDictationChunkResult {
        session_id: params.session_id,
        sequence: params.sequence,
        bytes_accepted,
        duration_ms,
        partial_text,
    })
}

pub(crate) async fn dictation_stop(
    core: &Arc<Core>,
    params: VoiceDictationStopParams,
) -> CoreResult<VoiceDictationResult> {
    let session = core
        .voice()
        .dictation
        .locked()
        .remove(&params.session_id)
        .ok_or_else(|| {
            CoreError::from(format!("unknown dictation session {}", params.session_id))
        })?;

    let duration_ms = session
        .estimated_duration_ms()
        .max(epoch_ms().saturating_sub(session.started_at));

    if params.cancel {
        return Ok(VoiceDictationResult {
            session_id: session.session_id,
            provider: session.provider,
            raw_text: String::new(),
            polished_text: String::new(),
            polish_applied: false,
            polish_provider: session.polish_provider,
            polish_ms: 0,
            duration_ms,
            cancelled: true,
        });
    }

    let cfg = core.voice().config_snapshot();
    let edge = core.voice().managed_edge();
    let secrets = cfg.resolve_secrets(edge.as_ref());
    let http = core.voice().http();

    let raw_text = polish::transcribe_audio(
        http,
        &session,
        &secrets,
        params.transcript_override.as_deref(),
    )
    .await
    .map_err(CoreError::from)?;

    let should_polish = params.polish.unwrap_or(session.polish_enabled);
    let polish_provider = if should_polish {
        session.polish_provider
    } else {
        sikemux_view::voice::PolishProvider::Disabled
    };
    let polished = polish::polish_transcript(
        http,
        &raw_text,
        polish_provider,
        &session.glossary,
        params.draft_context.as_deref(),
        &secrets,
    )
    .await;

    Ok(VoiceDictationResult {
        session_id: session.session_id,
        provider: session.provider,
        raw_text,
        polished_text: polished.text,
        polish_applied: polished.applied,
        polish_provider: polished.provider,
        polish_ms: polished.elapsed_ms,
        duration_ms,
        cancelled: false,
    })
}

pub(crate) fn duet_start(
    core: &Core,
    params: Option<VoiceDuetStartParams>,
) -> CoreResult<VoiceDuetSession> {
    let params = params.unwrap_or_default();
    let cfg = core.voice().config_snapshot();
    let edge = core.voice().managed_edge();
    let secrets = cfg.resolve_secrets(edge.as_ref());

    let provider =
        VoiceProviderRegistry::resolve_duet(cfg.duet_provider, params.provider, &secrets);
    let glossary = SessionGlossary::extract(core, params.project.as_deref(), None, &[]);
    let chief_agent_id = params.agent_id.clone().or_else(|| {
        glossary
            .project_folder
            .as_deref()
            .and_then(|folder| chief::chief_at(core, folder))
    });
    let agent_name = params
        .agent_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(|name| {
            if name.starts_with('@') {
                name.to_owned()
            } else {
                format!("@{name}")
            }
        })
        .unwrap_or_else(|| "@Chief".to_owned());

    let default_rate = bridge::duet_endpoint_spec(provider, secrets.managed_edge_url.as_deref())
        .map_or(DEFAULT_SAMPLE_RATE_HZ, |spec| spec.input_sample_rate_hz);
    let sample_rate_hz = params.sample_rate_hz.unwrap_or(default_rate);
    let max_spoken_words = params
        .max_spoken_words
        .unwrap_or(cfg.duet_max_words)
        .clamp(config::MIN_DUET_MAX_WORDS, config::MAX_DUET_MAX_WORDS);
    let progress_tick_secs = cfg.duet_progress_tick_secs;
    let started_at = bridge::now_ms();
    let session_id = format!("vduet-{}", uuid::Uuid::new_v4().simple());

    let project_label = glossary
        .project_folder
        .clone()
        .or_else(|| params.project.clone())
        .or_else(|| {
            core.workspaces()
                .projects()
                .first()
                .map(|p| p.path.to_string_lossy().into_owned())
        });

    let view = VoiceDuetSession {
        session_id: session_id.clone(),
        provider,
        project: project_label.clone(),
        chief_agent_id: chief_agent_id.clone(),
        sample_rate_hz,
        max_spoken_words,
        progress_tick_secs,
        tools: VoiceDuetTool::ALL.to_vec(),
        glossary: glossary.to_view(),
        started_at,
    };

    let snapshot = VoiceCallSnapshot {
        session_id: session_id.clone(),
        agent_id: chief_agent_id.clone(),
        agent_name,
        phase: VoiceCallPhase::Listening,
        muted: false,
        started_at,
        status_text: None,
        caption_prev: None,
        caption_now: None,
        speaker_now: None,
    };

    let state = DuetSessionState {
        session_id: session_id.clone(),
        provider,
        project: project_label,
        chief_agent_id,
        sample_rate_hz,
        max_spoken_words,
        progress_tick_secs,
        glossary,
        started_at,
        last_compacted_at: started_at,
        total_turns: 0,
        compactions: 0,
        turns: Vec::new(),
        compacted_summary: None,
    };

    core.voice().duet.locked().insert(session_id, state);
    *core.voice().active_call.locked() = Some(snapshot);
    core.device_view().mark_due();
    Ok(view)
}

pub(crate) fn duet_update(
    core: &Core,
    params: VoiceDuetUpdateParams,
) -> CoreResult<Option<VoiceCallSnapshot>> {
    let updated = {
        let mut active = core.voice().active_call.locked();
        let Some(call) = active.as_mut() else {
            return Ok(None);
        };
        if !params.session_id.is_empty() && call.session_id != params.session_id {
            return Ok(Some(call.clone()));
        }
        if let Some(muted) = params.muted {
            call.muted = muted;
            if muted {
                call.phase = VoiceCallPhase::Muted;
            } else if call.phase == VoiceCallPhase::Muted {
                call.phase = VoiceCallPhase::Listening;
            }
        }
        if let Some(phase) = params.phase {
            call.phase = if call.muted && phase == VoiceCallPhase::Listening {
                VoiceCallPhase::Muted
            } else {
                phase
            };
        }
        if let Some(status) = params.status_text {
            call.status_text = (!status.trim().is_empty()).then_some(status);
        }
        if let Some(prev) = params.caption_prev {
            call.caption_prev = (!prev.trim().is_empty()).then_some(prev);
        }
        if let Some(now) = params.caption_now {
            call.caption_now = (!now.trim().is_empty()).then_some(now);
        }
        if let Some(speaker) = params.speaker_now {
            call.speaker_now = (!speaker.trim().is_empty()).then_some(speaker);
        }
        Some(call.clone())
    };
    core.device_view().mark_due();
    Ok(updated)
}

pub(crate) fn duet_stop(
    core: &Core,
    params: VoiceDuetStopParams,
) -> CoreResult<VoiceDuetStopResult> {
    let removed = {
        let mut duet = core.voice().duet.locked();
        if params.session_id.is_empty() {
            duet.keys()
                .next()
                .cloned()
                .and_then(|key| duet.remove(&key))
        } else {
            duet.remove(&params.session_id)
        }
    };
    let cleared = {
        let mut active = core.voice().active_call.locked();
        let matches = active.as_ref().is_some_and(|call| {
            params.session_id.is_empty() || call.session_id == params.session_id
        });
        if matches {
            *active = None;
            true
        } else {
            false
        }
    };
    if removed.is_some() || cleared {
        core.device_view().mark_due();
    }
    let Some(session) = removed else {
        return Ok(VoiceDuetStopResult {
            session_id: params.session_id,
            stopped: cleared,
            turns_completed: 0,
            compactions: 0,
            duration_ms: 0,
            summary: None,
        });
    };

    let duration_ms = bridge::now_ms().saturating_sub(session.started_at);
    Ok(VoiceDuetStopResult {
        session_id: session.session_id,
        stopped: true,
        turns_completed: session.total_turns,
        compactions: session.compactions,
        duration_ms,
        summary: session.compacted_summary,
    })
}

#[cfg(test)]
mod tests {
    use super::bridge::{
        duet_endpoint_spec, format_spoken_reply, DuetSessionState, DuetToolCall, VoiceTurnBridge,
        COMPACTION_WINDOW_MS, MAX_RETAINED_TURNS,
    };
    use super::config::{
        ManagedVoiceEdge, ResolvedSecrets, VoiceConfig, VoiceProviderRegistry,
        DEFAULT_DUET_MAX_WORDS,
    };
    use super::glossary::SessionGlossary;
    use super::polish::{
        build_polish_system_prompt, local_cleanup, realtime_stream_endpoint, wrap_pcm16le_as_wav,
    };
    use super::*;
    use crate::server::ServerCore;
    use base64::Engine as _;
    use sikemux_calls::voice::{
        VoiceConfigSetParams, VoiceDictationAudioParams, VoiceDictationStartParams,
        VoiceDictationStopParams, VoiceDuetStartParams, VoiceDuetStopParams,
    };
    use sikemux_view::voice::{DictationProvider, DuetProvider, PolishProvider};

    struct TestEdge;

    impl ManagedVoiceEdge for TestEdge {
        fn edge_url(&self) -> Option<String> {
            Some("https://voice-edge.sikemux.com".to_owned())
        }

        fn auth_bearer(&self) -> Option<String> {
            Some("edge-secret-token".to_owned())
        }
    }

    #[test]
    fn provider_registry_prefers_managed_edge_then_byok_then_local_fallback() {
        let mut secrets = ResolvedSecrets::default();
        assert_eq!(
            VoiceProviderRegistry::resolve_dictation(DictationProvider::Auto, None, &secrets, true),
            DictationProvider::LocalParakeet
        );

        secrets.deepgram = Some("dg-key".to_owned());
        assert_eq!(
            VoiceProviderRegistry::resolve_dictation(DictationProvider::Auto, None, &secrets, true),
            DictationProvider::DeepgramNova3
        );

        secrets.elevenlabs = Some("el-key".to_owned());
        assert_eq!(
            VoiceProviderRegistry::resolve_dictation(DictationProvider::Auto, None, &secrets, true),
            DictationProvider::ElevenLabsScribe
        );

        secrets.managed_edge_url = Some("https://edge.example.com".to_owned());
        secrets.edge_supports_dictation = true;
        assert_eq!(
            VoiceProviderRegistry::resolve_dictation(DictationProvider::Auto, None, &secrets, true),
            DictationProvider::ManagedEdge
        );

        // Explicit override always wins over Auto priority.
        assert_eq!(
            VoiceProviderRegistry::resolve_dictation(
                DictationProvider::Auto,
                Some(DictationProvider::DeepgramNova3),
                &secrets,
                true
            ),
            DictationProvider::DeepgramNova3
        );
    }

    #[test]
    fn provider_registry_resolves_duet_and_polish_tiers() {
        let mut secrets = ResolvedSecrets::default();
        assert_eq!(
            VoiceProviderRegistry::resolve_polish(PolishProvider::Auto, true, &secrets),
            PolishProvider::LocalCleanup
        );
        assert_eq!(
            VoiceProviderRegistry::resolve_polish(PolishProvider::Auto, false, &secrets),
            PolishProvider::Disabled
        );

        secrets.openai = Some("oa".to_owned());
        assert_eq!(
            VoiceProviderRegistry::resolve_duet(DuetProvider::Auto, None, &secrets),
            DuetProvider::OpenAiRealtime
        );
        assert_eq!(
            VoiceProviderRegistry::resolve_polish(PolishProvider::Auto, true, &secrets),
            PolishProvider::OpenAiMini
        );

        secrets.deepgram = Some("dg".to_owned());
        secrets.cartesia = Some("ct".to_owned());
        assert_eq!(
            VoiceProviderRegistry::resolve_duet(DuetProvider::Auto, None, &secrets),
            DuetProvider::DeepgramFluxCartesia
        );

        secrets.gemini = Some("gm".to_owned());
        assert_eq!(
            VoiceProviderRegistry::resolve_duet(DuetProvider::Auto, None, &secrets),
            DuetProvider::GeminiLive
        );
        assert_eq!(
            VoiceProviderRegistry::resolve_polish(PolishProvider::Auto, true, &secrets),
            PolishProvider::GeminiFlash
        );

        secrets.groq = Some("gq".to_owned());
        assert_eq!(
            VoiceProviderRegistry::resolve_polish(PolishProvider::Auto, true, &secrets),
            PolishProvider::GroqFast
        );
    }

    #[test]
    fn config_view_never_exposes_raw_api_keys_and_validates_edge_url() {
        let mut cfg = VoiceConfig::default();
        assert!(cfg
            .apply_update(VoiceConfigSetParams {
                managed_edge_url: Some("ftp://evil.example.com".to_owned()),
                ..VoiceConfigSetParams::default()
            })
            .is_err());

        cfg.apply_update(VoiceConfigSetParams {
            elevenlabs_api_key: Some("el-secret-123".to_owned()),
            gemini_api_key: Some("gm-secret-456".to_owned()),
            duet_max_words: Some(250),
            ..VoiceConfigSetParams::default()
        })
        .expect("valid update");

        let edge: Arc<dyn ManagedVoiceEdge> = Arc::new(TestEdge);
        let view = cfg.to_view(Some(&edge));
        let json = serde_json::to_string(&view).expect("serialize view");
        assert!(!json.contains("el-secret-123"));
        assert!(!json.contains("gm-secret-456"));
        assert!(!json.contains("edge-secret-token"));
        assert!(view.has_elevenlabs_key);
        assert!(view.has_gemini_key);
        assert!(view.managed_edge_configured);
        assert_eq!(view.duet_max_words, 150);
    }

    #[test]
    fn glossary_deduplicates_and_formats_polish_prompt() {
        let glossary = SessionGlossary::from_parts(
            Some("Sikemux".to_owned()),
            Some("/tmp/sikemux".to_owned()),
            vec![
                "Chief".to_owned(),
                "@Kishore".to_owned(),
                "@chief".to_owned(),
            ],
            vec![
                "Composer.swift".to_owned(),
                "VoiceInput.kt".to_owned(),
                "composer.swift".to_owned(),
            ],
            vec![
                "Track 3 Unified Voice Core".to_owned(),
                "Ship Mobile_Live_Duet".to_owned(),
            ],
            &["Scribe_v2".to_owned()],
        );

        assert_eq!(glossary.teammates, vec!["@Chief", "@Kishore"]);
        assert_eq!(glossary.files, vec!["Composer.swift", "VoiceInput.kt"]);
        assert!(glossary.keyterms.iter().any(|t| t == "Scribe_v2"));
        assert!(glossary.keyterms.iter().any(|t| t == "@Chief"));
        assert!(glossary.keyterms.iter().any(|t| t == "Composer.swift"));

        let prompt = build_polish_system_prompt(&glossary);
        assert!(prompt.contains("Workspace: Sikemux"));
        assert!(prompt.contains("@Chief, @Kishore"));
        assert!(prompt.contains("Composer.swift"));
        assert!(!prompt.contains('—'));
    }

    #[test]
    fn local_cleanup_strips_fillers_self_corrections_and_restores_mentions() {
        let glossary = SessionGlossary::from_parts(
            Some("Sikemux".to_owned()),
            None,
            vec!["@Chief".to_owned(), "@Takao".to_owned()],
            vec!["Composer.swift".to_owned()],
            Vec::new(),
            &["Deepgram".to_owned()],
        );

        let cleaned = local_cleanup(
            "um send this to at chief scratch that, uh ask at takao to check composer.swift with deepgram — thanks",
            &glossary,
        );
        assert_eq!(
            cleaned,
            "Ask @Takao to check Composer.swift with Deepgram, thanks"
        );
        assert!(!cleaned.contains('—'));
    }

    #[test]
    fn wav_wrapper_produces_valid_pcm16_header() {
        let pcm = vec![0u8; 320];
        let wav = wrap_pcm16le_as_wav(&pcm, 16_000, 1);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(wav.len(), 44 + 320);
        let rate = u32::from_le_bytes([wav[24], wav[25], wav[26], wav[27]]);
        assert_eq!(rate, 16_000);
    }

    #[test]
    fn spoken_reply_enforces_90_word_cap_and_preserves_trailing_question() {
        let long_body = (1..=110)
            .map(|i| format!("word{i}"))
            .collect::<Vec<_>>()
            .join(" ");
        let input = format!(
            "## Update\n- **Done**: Check https://example.com/pr/42 — `{long_body}`.\nShould I deploy this now?"
        );
        let spoken = format_spoken_reply(&input, DEFAULT_DUET_MAX_WORDS as usize);
        let count = spoken.split_whitespace().count();
        assert!(
            count <= DEFAULT_DUET_MAX_WORDS as usize,
            "got {count} words"
        );
        assert!(
            spoken.ends_with("Should I deploy this now?"),
            "got: {spoken}"
        );
        assert!(!spoken.contains("https://"));
        assert!(!spoken.contains('—'));
        assert!(!spoken.contains("**"));
    }

    #[test]
    fn duet_session_compacts_history_on_4_minute_window_and_turn_cap() {
        let mut session = DuetSessionState {
            session_id: "vduet-test".to_owned(),
            provider: DuetProvider::GeminiLive,
            project: None,
            chief_agent_id: None,
            sample_rate_hz: 16_000,
            max_spoken_words: DEFAULT_DUET_MAX_WORDS,
            progress_tick_secs: 12,
            glossary: SessionGlossary::default(),
            started_at: 1_000,
            last_compacted_at: 1_000,
            total_turns: 0,
            compactions: 0,
            turns: Vec::new(),
            compacted_summary: None,
        };

        for idx in 0..(MAX_RETAINED_TURNS + 2) {
            session.record_turn(
                "person",
                format!("Turn number {idx} asking @Chief for status"),
                Some(VoiceDuetTool::WorkStatus),
                1_000 + (idx as u64) * 5_000,
            );
        }
        assert!(session.compactions >= 1);
        assert!(session.turns.len() <= MAX_RETAINED_TURNS);
        assert!(session.compacted_summary.is_some());

        let before = session.compactions;
        let compacted = session.record_turn(
            "person",
            "Four minutes later check in",
            None,
            session.last_compacted_at + COMPACTION_WINDOW_MS + 1,
        );
        assert!(compacted);
        assert_eq!(session.compactions, before + 1);
    }

    #[test]
    fn bridge_exposes_exactly_five_delegate_tools_and_endpoints() {
        let schemas = VoiceTurnBridge::tool_schemas();
        let names: Vec<&str> = schemas
            .iter()
            .filter_map(|s| s.get("name").and_then(serde_json::Value::as_str))
            .collect();
        assert_eq!(
            names,
            vec![
                "ask_chief",
                "steer_work",
                "work_status",
                "answer_ask",
                "cancel_work",
            ]
        );
        assert!(realtime_stream_endpoint(
            DictationProvider::ElevenLabsScribe,
            16_000,
            Some("en"),
            None
        )
        .is_some());
        assert!(duet_endpoint_spec(DuetProvider::GeminiLive, None).is_some());
        assert!(duet_endpoint_spec(
            DuetProvider::ManagedEdge,
            Some("https://voice-edge.sikemux.com")
        )
        .is_some());
        let tick = VoiceTurnBridge::progress_tick(12, Some("billing audit"));
        assert!(tick.contains("@Chief"));
        assert!(!tick.contains('—'));
    }

    #[tokio::test]
    async fn core_voice_dictation_duet_and_config_roundtrip() {
        let dir = tempfile::tempdir().expect("temp dir");
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).expect("data dir");
        let core = Core::new(
            sikemux_wire::protocol::BuildIdentity::default(),
            Some(&data),
        )
        .expect("core");

        let updated = config_set(
            &core,
            VoiceConfigSetParams {
                polish_provider: Some(PolishProvider::LocalCleanup),
                duet_max_words: Some(80),
                ..VoiceConfigSetParams::default()
            },
        )
        .expect("config set");
        assert_eq!(updated.duet_max_words, 80);
        assert_eq!(
            updated.resolved_polish_provider,
            PolishProvider::LocalCleanup
        );
        assert!(data.join(CONFIG_FILE).is_file());

        let started = dictation_start(
            &core,
            Some(VoiceDictationStartParams {
                extra_terms: vec!["SikemuxCore".to_owned()],
                ..VoiceDictationStartParams::default()
            }),
        )
        .expect("dictation start");
        assert!(started.glossary.keyterms.iter().any(|t| t == "SikemuxCore"));

        let pcm = base64::engine::general_purpose::STANDARD.encode(vec![0u8; 640]);
        let chunk = dictation_audio(
            &core,
            VoiceDictationAudioParams {
                session_id: started.session_id.clone(),
                audio_base64: pcm,
                sequence: 1,
                is_final: true,
                transcript_hint: Some("um ask at chief about sikemuxcore".to_owned()),
            },
        )
        .expect("dictation audio");
        assert_eq!(chunk.bytes_accepted, 640);
        assert_eq!(chunk.duration_ms, 20);

        let stopped = dictation_stop(
            &core,
            VoiceDictationStopParams {
                session_id: started.session_id,
                cancel: false,
                polish: Some(true),
                draft_context: None,
                transcript_override: Some("um ask at chief about sikemuxcore".to_owned()),
            },
        )
        .await
        .expect("dictation stop");
        assert_eq!(stopped.polished_text, "Ask @Chief about SikemuxCore");
        assert!(stopped.polish_applied);

        let duet = duet_start(&core, Some(VoiceDuetStartParams::default())).expect("duet start");
        assert_eq!(duet.tools.len(), 5);
        assert_eq!(duet.max_spoken_words, 80);

        let status_result = VoiceTurnBridge::execute_tool(
            &core,
            duet.project.as_deref(),
            duet.chief_agent_id.as_deref(),
            duet.max_spoken_words,
            &crate::server::access::Peer::App,
            DuetToolCall::WorkStatus { focus: None },
        )
        .await;
        assert!(status_result.ok);
        assert!(!status_result.spoken_reply.is_empty());

        let duet_done = duet_stop(
            &core,
            VoiceDuetStopParams {
                session_id: duet.session_id,
                reason: Some("done".to_owned()),
            },
        )
        .expect("duet stop");
        assert!(duet_done.stopped);
    }
}
