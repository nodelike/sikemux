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
pub mod local_parakeet;
pub mod polish;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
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
use local_parakeet::LocalParakeetRunner;
use polish::{DictationSessionState, DEFAULT_CHANNELS, DEFAULT_SAMPLE_RATE_HZ};

const CONFIG_FILE: &str = "voice-config.json";
const PARTIAL_WINDOW_SECONDS: usize = 15;

pub(crate) struct Voice {
    data_dir: Option<PathBuf>,
    kept: Kept,
    config: Mutex<VoiceConfig>,
    edge: RwLock<Option<Arc<dyn ManagedVoiceEdge>>>,
    http: OnceLock<reqwest::Client>,
    local_parakeet: Arc<LocalParakeetRunner>,
    dictation: Arc<Mutex<HashMap<String, DictationSessionState>>>,
    duet: Mutex<HashMap<String, DuetSessionState>>,
    active_call: Mutex<Option<VoiceCallSnapshot>>,
}

impl Voice {
    pub(crate) fn new(data_dir: Option<&Path>) -> Self {
        let kept = Kept::new(data_dir, CONFIG_FILE);
        let config: VoiceConfig = kept.load();
        Self {
            data_dir: data_dir.map(Path::to_path_buf),
            kept,
            config: Mutex::new(config),
            edge: RwLock::new(None),
            http: OnceLock::new(),
            local_parakeet: Arc::new(LocalParakeetRunner::default()),
            dictation: Arc::new(Mutex::new(HashMap::new())),
            duet: Mutex::new(HashMap::new()),
            active_call: Mutex::new(None),
        }
    }

    pub(crate) fn local_parakeet_installed(&self) -> bool {
        local_parakeet::is_installed(self.data_dir.as_deref())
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
    let parakeet_installed = core.voice().local_parakeet_installed();
    core.voice()
        .config
        .locked()
        .to_view(edge.as_ref(), parakeet_installed)
}

pub(crate) fn config_set(core: &Core, params: VoiceConfigSetParams) -> CoreResult<VoiceConfigView> {
    let edge = core.voice().managed_edge();
    let parakeet_installed = core.voice().local_parakeet_installed();
    let (view, prepared) = {
        let mut guard = core.voice().config.locked();
        guard.apply_update(params).map_err(CoreError::from)?;
        let view = guard.to_view(edge.as_ref(), parakeet_installed);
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
    let parakeet_ready = local_parakeet_available(
        cfg.local_mac_fallback,
        core.voice().local_parakeet_installed(),
    );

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
        latest_partial: None,
        last_partial_bytes: 0,
        partial_in_flight: false,
    };

    core.voice().dictation.locked().insert(session_id, state);
    Ok(view)
}

pub(crate) fn dictation_audio(
    core: &Core,
    params: VoiceDictationAudioParams,
) -> CoreResult<VoiceDictationChunkResult> {
    let mut partial_job: Option<(String, Vec<u8>, u32, u8)> = None;
    let (bytes_accepted, duration_ms, partial_text) = {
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

        let bytes_per_sec =
            (session.sample_rate_hz.max(1) as usize) * (session.channels.max(1) as usize) * 2;
        let min_bytes = (bytes_per_sec * 4) / 5;
        let should_decode_partial = session.provider
            == sikemux_view::voice::DictationProvider::LocalParakeet
            && session.encoding == VoiceAudioEncoding::Pcm16le
            && !params.is_final
            && !session.partial_in_flight
            && session.audio_bytes.len() >= min_bytes
            && session
                .audio_bytes
                .len()
                .saturating_sub(session.last_partial_bytes)
                >= bytes_per_sec;

        if should_decode_partial {
            let max_window = bytes_per_sec.saturating_mul(PARTIAL_WINDOW_SECONDS);
            let frame_bytes = (session.channels.max(1) as usize) * 2;
            let raw_start = session.audio_bytes.len().saturating_sub(max_window);
            let start = raw_start - (raw_start % frame_bytes.max(2));
            if let Some(slice) = session.audio_bytes.get(start..) {
                session.partial_in_flight = true;
                session.last_partial_bytes = session.audio_bytes.len();
                partial_job = Some((
                    session.session_id.clone(),
                    slice.to_vec(),
                    session.sample_rate_hz,
                    session.channels,
                ));
            }
        }

        let partial_text = session.latest_partial.clone().or_else(|| {
            (!session.partial_hints.is_empty()).then(|| session.partial_hints.join(" "))
        });
        (bytes_accepted, duration_ms, partial_text)
    };

    if let Some((session_id, pcm_slice, sample_rate_hz, channels)) = partial_job {
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let runner = Arc::clone(&core.voice().local_parakeet);
            let dictation = Arc::clone(&core.voice().dictation);
            let data_dir = core.voice().data_dir.clone();
            handle.spawn_blocking(move || {
                let decoded = runner.transcribe_audio_bytes(
                    data_dir.as_deref(),
                    &pcm_slice,
                    sample_rate_hz,
                    channels,
                    VoiceAudioEncoding::Pcm16le,
                );
                let mut sessions = dictation.locked();
                if let Some(session) = sessions.get_mut(&session_id) {
                    session.partial_in_flight = false;
                    if let Ok(text) = decoded {
                        let trimmed = text.trim();
                        if !trimmed.is_empty() {
                            session.latest_partial = Some(trimmed.to_owned());
                        }
                    }
                }
            });
        } else {
            let mut sessions = core.voice().dictation.locked();
            if let Some(session) = sessions.get_mut(&session_id) {
                session.partial_in_flight = false;
            }
        }
    }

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
        &core.voice().local_parakeet,
        core.voice().data_dir.as_deref(),
        cfg.local_mac_fallback,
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
    let mut recorded_turn: Option<(String, String, String)> = None;
    let updated = {
        let mut active = core.voice().active_call.locked();
        let Some(call) = active.as_mut() else {
            return Ok(None);
        };
        if !params.session_id.is_empty() && call.session_id != params.session_id {
            return Ok(Some(call.clone()));
        }
        let prev_phase = call.phase;
        let prev_caption = call.caption_now.clone();
        let prev_speaker = call.speaker_now.clone();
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
        if matches!(
            params.phase,
            Some(VoiceCallPhase::Thinking | VoiceCallPhase::Speaking)
        ) {
            if let (Some(speaker), Some(text)) =
                (call.speaker_now.as_ref(), call.caption_now.as_ref())
            {
                let phase_entered = prev_phase != call.phase;
                let text_changed = prev_caption.as_deref() != Some(text.as_str())
                    || prev_speaker.as_deref() != Some(speaker.as_str());
                if phase_entered || text_changed {
                    recorded_turn = Some((call.session_id.clone(), speaker.clone(), text.clone()));
                }
            }
        }
        Some(call.clone())
    };
    if let Some((session_id, speaker, text)) = recorded_turn {
        if let Some(session) = core.voice().duet.locked().get_mut(&session_id) {
            session.record_turn(speaker, text, None, bridge::now_ms());
        }
    }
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
        let view = cfg.to_view(Some(&edge), false);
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

    #[test]
    fn duet_update_counts_finalized_turns_and_ignores_partials() {
        let dir = tempfile::tempdir().expect("temp dir");
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).expect("data dir");
        let core = Core::new(
            sikemux_wire::protocol::BuildIdentity::default(),
            Some(&data),
        )
        .expect("core");

        let duet = duet_start(&core, Some(VoiceDuetStartParams::default())).expect("duet start");

        // Streaming partial in Listening must not increment turns_completed.
        duet_update(
            &core,
            VoiceDuetUpdateParams {
                session_id: duet.session_id.clone(),
                caption_now: Some("check ci".to_owned()),
                speaker_now: Some("You".to_owned()),
                ..Default::default()
            },
        )
        .expect("partial update");

        // Finalizing the user turn into Thinking counts once even if text matched the last partial.
        duet_update(
            &core,
            VoiceDuetUpdateParams {
                session_id: duet.session_id.clone(),
                phase: Some(VoiceCallPhase::Thinking),
                status_text: Some("@Chief thinking…".to_owned()),
                caption_now: Some("check ci".to_owned()),
                speaker_now: Some("You".to_owned()),
                ..Default::default()
            },
        )
        .expect("user turn update");

        // Progress status updates while Thinking must not double-count the user turn.
        duet_update(
            &core,
            VoiceDuetUpdateParams {
                session_id: duet.session_id.clone(),
                phase: Some(VoiceCallPhase::Thinking),
                status_text: Some("Reading logs…".to_owned()),
                ..Default::default()
            },
        )
        .expect("thinking status update");

        // Speaking turn from @Chief counts as the second turn.
        duet_update(
            &core,
            VoiceDuetUpdateParams {
                session_id: duet.session_id.clone(),
                phase: Some(VoiceCallPhase::Speaking),
                caption_prev: Some("check ci".to_owned()),
                caption_now: Some("CI is green.".to_owned()),
                speaker_now: Some("@Chief".to_owned()),
                ..Default::default()
            },
        )
        .expect("speaking turn update");

        let stopped = duet_stop(
            &core,
            VoiceDuetStopParams {
                session_id: duet.session_id,
                reason: Some("ended_by_user".to_owned()),
            },
        )
        .expect("duet stop");
        assert!(stopped.stopped);
        assert_eq!(stopped.turns_completed, 2);
    }

    #[test]
    fn local_parakeet_short_audio_returns_empty_transcript() {
        let runner = LocalParakeetRunner::default();
        let short_pcm = vec![0u8; 3_200]; // 100ms at 16 kHz mono PCM16LE (< 300ms minimum)
        let text = runner
            .transcribe_audio_bytes(None, &short_pcm, 16_000, 1, VoiceAudioEncoding::Pcm16le)
            .expect("short audio should succeed as empty");
        assert!(text.is_empty());
    }

    #[cfg(unix)]
    mod local_parakeet_tests {
        use super::*;
        use std::ffi::OsString;
        use std::os::unix::fs::PermissionsExt as _;

        static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

        struct EnvGuard {
            saved: Vec<(&'static str, Option<OsString>)>,
        }

        impl EnvGuard {
            fn clear_cloud_and_set(overrides: &[(&'static str, Option<&Path>)]) -> Self {
                const CLOUD_KEYS: &[&str] = &[
                    "ELEVENLABS_API_KEY",
                    "DEEPGRAM_API_KEY",
                    "SIKEMUX_VOICE_EDGE_URL",
                    "SIKEMUX_VOICE_EDGE_TOKEN",
                    "GEMINI_API_KEY",
                    "GOOGLE_API_KEY",
                    "OPENAI_API_KEY",
                    "GROQ_API_KEY",
                    "ANTHROPIC_API_KEY",
                    "SIKEMUX_VOICE_EXECUTABLE",
                    "SIKEMUX_VOICE_MODELS_DIR",
                ];
                let mut saved = Vec::new();
                for &key in CLOUD_KEYS {
                    saved.push((key, std::env::var_os(key)));
                    std::env::remove_var(key);
                }
                for &(key, val) in overrides {
                    if !CLOUD_KEYS.contains(&key) {
                        saved.push((key, std::env::var_os(key)));
                    }
                    match val {
                        Some(path) => std::env::set_var(key, path),
                        None => std::env::remove_var(key),
                    }
                }
                Self { saved }
            }
        }

        impl Drop for EnvGuard {
            fn drop(&mut self) {
                for (key, prev) in self.saved.drain(..).rev() {
                    match prev {
                        Some(val) => std::env::set_var(key, val),
                        None => std::env::remove_var(key),
                    }
                }
            }
        }

        fn install_fake_models(models_dir: &Path) {
            std::fs::create_dir_all(models_dir.join("parakeet-tdt-0.6b-v3/Encoder.mlmodelc"))
                .expect("create fake models sentinel");
        }

        fn write_executable_script(path: &Path, body: &str) {
            std::fs::write(path, body).expect("write helper script");
            let mut perms = std::fs::metadata(path).expect("metadata").permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(path, perms).expect("chmod +x");
        }

        #[tokio::test]
        async fn local_parakeet_warm_helper_transcribes_mobile_pcm_and_polishes() {
            let _lock = ENV_LOCK.lock().await;
            let dir = tempfile::tempdir().expect("tempdir");
            let data = dir.path().join("data");
            let models = dir.path().join("models");
            let helper = dir.path().join("sikemux-voice");
            let prepare_log = dir.path().join("prepares.log");
            std::fs::create_dir_all(&data).expect("data");
            install_fake_models(&models);
            write_executable_script(
                &helper,
                &format!(
                    r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"type":"prepare"'*)
      echo 1 >> "{}"
      echo '{{"type":"ready"}}'
      ;;
    *'"type":"transcribeFile"'*)
      echo '{{"type":"transcript","text":"um ask at chief about sikemuxcore","seconds":0.05}}'
      ;;
  esac
done
"#,
                    prepare_log.display()
                ),
            );
            let _env = EnvGuard::clear_cloud_and_set(&[
                ("SIKEMUX_VOICE_EXECUTABLE", Some(&helper)),
                ("SIKEMUX_VOICE_MODELS_DIR", Some(&models)),
            ]);

            let core = Core::new(
                sikemux_wire::protocol::BuildIdentity::default(),
                Some(&data),
            )
            .expect("core");

            let cfg_view = config_get(&core);
            assert!(cfg_view.local_parakeet_available);
            assert_eq!(
                cfg_view.resolved_dictation_provider,
                DictationProvider::LocalParakeet
            );

            // First dictation session: mobile PCM16LE chunks -> warm helper -> LocalCleanup polish.
            let started = dictation_start(
                &core,
                Some(VoiceDictationStartParams {
                    extra_terms: vec!["SikemuxCore".to_owned()],
                    ..VoiceDictationStartParams::default()
                }),
            )
            .expect("start");
            assert_eq!(started.provider, DictationProvider::LocalParakeet);

            let half_sec = base64::engine::general_purpose::STANDARD.encode(vec![0u8; 16_000]);
            let chunk = dictation_audio(
                &core,
                VoiceDictationAudioParams {
                    session_id: started.session_id.clone(),
                    audio_base64: half_sec.clone(),
                    sequence: 1,
                    is_final: true,
                    transcript_hint: None,
                },
            )
            .expect("audio");
            assert_eq!(chunk.bytes_accepted, 16_000);
            assert_eq!(chunk.duration_ms, 500);

            let result = dictation_stop(
                &core,
                VoiceDictationStopParams {
                    session_id: started.session_id,
                    cancel: false,
                    polish: Some(true),
                    draft_context: None,
                    transcript_override: None,
                },
            )
            .await
            .expect("stop");
            assert_eq!(result.provider, DictationProvider::LocalParakeet);
            assert_eq!(result.raw_text, "um ask at chief about sikemuxcore");
            assert_eq!(result.polished_text, "Ask @Chief about SikemuxCore");

            let wire_json: serde_json::Value =
                serde_json::to_value(&result).expect("serialize dictation result");
            assert_eq!(wire_json["rawText"], "um ask at chief about sikemuxcore");
            assert_eq!(wire_json["polishedText"], "Ask @Chief about SikemuxCore");

            // Second session reuses the warm helper without re-running prepare.
            let second = dictation_start(&core, None).expect("second start");
            dictation_audio(
                &core,
                VoiceDictationAudioParams {
                    session_id: second.session_id.clone(),
                    audio_base64: half_sec,
                    sequence: 1,
                    is_final: true,
                    transcript_hint: None,
                },
            )
            .expect("second audio");
            let second_res = dictation_stop(
                &core,
                VoiceDictationStopParams {
                    session_id: second.session_id,
                    cancel: false,
                    polish: Some(false),
                    draft_context: None,
                    transcript_override: None,
                },
            )
            .await
            .expect("second stop");
            assert_eq!(second_res.raw_text, "um ask at chief about sikemuxcore");
            assert_eq!(
                second_res.polished_text,
                "um ask at chief about sikemuxcore"
            );

            let prepares = std::fs::read_to_string(&prepare_log)
                .expect("read prepare log")
                .lines()
                .count();
            assert_eq!(prepares, 1, "warm helper should only prepare once");
        }

        #[tokio::test]
        async fn local_parakeet_falls_back_to_oneshot_transcribe_for_older_helper() {
            let _lock = ENV_LOCK.lock().await;
            let dir = tempfile::tempdir().expect("tempdir");
            let data = dir.path().join("data");
            let models = dir.path().join("models");
            let helper = dir.path().join("sikemux-voice");
            std::fs::create_dir_all(&data).expect("data");
            install_fake_models(&models);
            write_executable_script(
                &helper,
                r#"#!/bin/sh
if [ "$1" = "--transcribe" ]; then
  echo '{"type":"transcript","text":"oneshot fallback works","seconds":0.08}'
  exit 0
fi
while IFS= read -r line; do
  case "$line" in
    *'"type":"prepare"'*)
      echo '{"type":"ready"}'
      ;;
    *'"type":"transcribeFile"'*)
      echo '{"type":"error","reason":"protocol","message":"unknown command"}'
      ;;
  esac
done
"#,
            );
            let _env = EnvGuard::clear_cloud_and_set(&[
                ("SIKEMUX_VOICE_EXECUTABLE", Some(&helper)),
                ("SIKEMUX_VOICE_MODELS_DIR", Some(&models)),
            ]);

            let core = Core::new(
                sikemux_wire::protocol::BuildIdentity::default(),
                Some(&data),
            )
            .expect("core");
            let started = dictation_start(&core, None).expect("start");
            let half_sec = base64::engine::general_purpose::STANDARD.encode(vec![0u8; 16_000]);
            dictation_audio(
                &core,
                VoiceDictationAudioParams {
                    session_id: started.session_id.clone(),
                    audio_base64: half_sec,
                    sequence: 1,
                    is_final: true,
                    transcript_hint: None,
                },
            )
            .expect("audio");
            let result = dictation_stop(
                &core,
                VoiceDictationStopParams {
                    session_id: started.session_id,
                    cancel: false,
                    polish: Some(false),
                    draft_context: None,
                    transcript_override: None,
                },
            )
            .await
            .expect("oneshot fallback should succeed");
            assert_eq!(result.raw_text, "oneshot fallback works");
            assert_eq!(result.polished_text, "oneshot fallback works");
        }

        #[tokio::test]
        async fn missing_models_preserves_mac_override_and_surfaces_actionable_error() {
            let _lock = ENV_LOCK.lock().await;
            let dir = tempfile::tempdir().expect("tempdir");
            let data = dir.path().join("data");
            let empty_models = dir.path().join("empty-models");
            std::fs::create_dir_all(&data).expect("data");
            std::fs::create_dir_all(&empty_models).expect("empty models");
            let _env =
                EnvGuard::clear_cloud_and_set(&[("SIKEMUX_VOICE_MODELS_DIR", Some(&empty_models))]);

            let core = Core::new(
                sikemux_wire::protocol::BuildIdentity::default(),
                Some(&data),
            )
            .expect("core");
            assert!(!config_get(&core).local_parakeet_available);

            // Mac desktop path: dictation_start succeeds and transcript_override still works.
            let mac_session = dictation_start(&core, None).expect("mac start must not fail");
            let mac_res = dictation_stop(
                &core,
                VoiceDictationStopParams {
                    session_id: mac_session.session_id,
                    cancel: false,
                    polish: Some(false),
                    draft_context: None,
                    transcript_override: Some("hello from mac".to_owned()),
                },
            )
            .await
            .expect("mac override must succeed");
            assert_eq!(mac_res.polished_text, "hello from mac");

            // Mobile audio path without models or cloud keys returns an actionable error.
            let mobile_session = dictation_start(&core, None).expect("mobile start");
            let half_sec = base64::engine::general_purpose::STANDARD.encode(vec![0u8; 16_000]);
            dictation_audio(
                &core,
                VoiceDictationAudioParams {
                    session_id: mobile_session.session_id.clone(),
                    audio_base64: half_sec,
                    sequence: 1,
                    is_final: true,
                    transcript_hint: None,
                },
            )
            .expect("mobile audio");
            let err = dictation_stop(
                &core,
                VoiceDictationStopParams {
                    session_id: mobile_session.session_id,
                    cancel: false,
                    polish: Some(false),
                    draft_context: None,
                    transcript_override: None,
                },
            )
            .await
            .expect_err("mobile stop without models or keys must error");
            let msg = err.to_string();
            assert!(
                msg.contains("ElevenLabs") || msg.contains("speech model"),
                "expected actionable error, got: {msg}"
            );
        }
    }
}
