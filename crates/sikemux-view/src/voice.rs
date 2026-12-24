//! Unified voice protocol views shared by Desktop (Mac) and Mobile (iOS/Android) clients.
//!
//! Secret API keys never appear in these views; only non-secret provider selection and boolean
//! configuration indicators travel across the wire.

use serde::{Deserialize, Serialize};

/// Audio stream encoding sent from clients to the core unified voice engine.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceAudioEncoding {
    #[default]
    Pcm16le,
    Opus,
    Wav,
    Webm,
}

impl VoiceAudioEncoding {
    pub const fn as_str(self) -> &'static str {
        match self {
            VoiceAudioEncoding::Pcm16le => "pcm16le",
            VoiceAudioEncoding::Opus => "opus",
            VoiceAudioEncoding::Wav => "wav",
            VoiceAudioEncoding::Webm => "webm",
        }
    }

    pub const fn mime_type(self) -> &'static str {
        match self {
            VoiceAudioEncoding::Pcm16le => "audio/pcm",
            VoiceAudioEncoding::Opus => "audio/ogg",
            VoiceAudioEncoding::Wav => "audio/wav",
            VoiceAudioEncoding::Webm => "audio/webm",
        }
    }
}

/// Speech-to-text dictation engine resolved by the core unified voice subsystem.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DictationProvider {
    #[default]
    Auto,
    ManagedEdge,
    ElevenLabsScribe,
    DeepgramNova3,
    LocalParakeet,
}

impl DictationProvider {
    pub const fn as_str(self) -> &'static str {
        match self {
            DictationProvider::Auto => "auto",
            DictationProvider::ManagedEdge => "managed_edge",
            DictationProvider::ElevenLabsScribe => "elevenlabs_scribe",
            DictationProvider::DeepgramNova3 => "deepgram_nova3",
            DictationProvider::LocalParakeet => "local_parakeet",
        }
    }
}

/// Live two-way voice conversation ("Duet") engine resolved by the core unified voice subsystem.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DuetProvider {
    #[default]
    Auto,
    ManagedEdge,
    GeminiLive,
    DeepgramFluxCartesia,
    OpenAiRealtime,
}

impl DuetProvider {
    pub const fn as_str(self) -> &'static str {
        match self {
            DuetProvider::Auto => "auto",
            DuetProvider::ManagedEdge => "managed_edge",
            DuetProvider::GeminiLive => "gemini_live",
            DuetProvider::DeepgramFluxCartesia => "deepgram_flux_cartesia",
            DuetProvider::OpenAiRealtime => "openai_realtime",
        }
    }
}

/// Contextual polish pass engine used after raw dictation STT.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PolishProvider {
    #[default]
    Auto,
    Disabled,
    ManagedEdge,
    GroqFast,
    OpenAiMini,
    GeminiFlash,
    AnthropicHaiku,
    LocalCleanup,
}

impl PolishProvider {
    pub const fn as_str(self) -> &'static str {
        match self {
            PolishProvider::Auto => "auto",
            PolishProvider::Disabled => "disabled",
            PolishProvider::ManagedEdge => "managed_edge",
            PolishProvider::GroqFast => "groq_fast",
            PolishProvider::OpenAiMini => "openai_mini",
            PolishProvider::GeminiFlash => "gemini_flash",
            PolishProvider::AnthropicHaiku => "anthropic_haiku",
            PolishProvider::LocalCleanup => "local_cleanup",
        }
    }
}

/// The five narrow delegate tools exposed by the Duet sideband bridge to drive `@Chief`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceDuetTool {
    AskChief,
    SteerWork,
    WorkStatus,
    AnswerAsk,
    CancelWork,
}

impl VoiceDuetTool {
    pub const ALL: [VoiceDuetTool; 5] = [
        VoiceDuetTool::AskChief,
        VoiceDuetTool::SteerWork,
        VoiceDuetTool::WorkStatus,
        VoiceDuetTool::AnswerAsk,
        VoiceDuetTool::CancelWork,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            VoiceDuetTool::AskChief => "ask_chief",
            VoiceDuetTool::SteerWork => "steer_work",
            VoiceDuetTool::WorkStatus => "work_status",
            VoiceDuetTool::AnswerAsk => "answer_ask",
            VoiceDuetTool::CancelWork => "cancel_work",
        }
    }
}

/// Speaking voice tone used for Live Voice Call replies.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceTone {
    #[default]
    Calm,
    Bright,
    Warm,
}

impl VoiceTone {
    pub const ALL: [VoiceTone; 3] = [VoiceTone::Calm, VoiceTone::Bright, VoiceTone::Warm];

    pub const fn as_str(self) -> &'static str {
        match self {
            VoiceTone::Calm => "calm",
            VoiceTone::Bright => "bright",
            VoiceTone::Warm => "warm",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            VoiceTone::Calm => "Calm",
            VoiceTone::Bright => "Bright",
            VoiceTone::Warm => "Warm",
        }
    }
}

/// Live voice call phase mirrored across Desktop GPUI, Mac Notch, and Mobile clients.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceCallPhase {
    #[default]
    Listening,
    Thinking,
    Speaking,
    BargeIn,
    Muted,
}

impl VoiceCallPhase {
    pub const fn as_str(self) -> &'static str {
        match self {
            VoiceCallPhase::Listening => "listening",
            VoiceCallPhase::Thinking => "thinking",
            VoiceCallPhase::Speaking => "speaking",
            VoiceCallPhase::BargeIn => "barge_in",
            VoiceCallPhase::Muted => "muted",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            VoiceCallPhase::Listening => "Listening",
            VoiceCallPhase::Thinking => "Thinking",
            VoiceCallPhase::Speaking => "Speaking",
            VoiceCallPhase::BargeIn => "Go ahead, I stopped",
            VoiceCallPhase::Muted => "Muted",
        }
    }
}

/// Live call state broadcast in `DeviceView` so GPUI desktop and the Mac Notch stay in sync.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceCallSnapshot {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    pub agent_name: String,
    #[serde(default)]
    pub phase: VoiceCallPhase,
    #[serde(default)]
    pub muted: bool,
    pub started_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caption_prev: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caption_now: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speaker_now: Option<String>,
}

fn default_true() -> bool {
    true
}

/// Secret-free snapshot of the unified voice configuration and active provider resolution.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceConfigView {
    pub dictation_provider: DictationProvider,
    pub duet_provider: DuetProvider,
    pub polish_provider: PolishProvider,
    #[serde(default)]
    pub polish_enabled: bool,
    #[serde(default)]
    pub local_mac_fallback: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub managed_edge_url: Option<String>,
    #[serde(default)]
    pub managed_edge_configured: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
    #[serde(default)]
    pub duet_max_words: u32,
    #[serde(default)]
    pub duet_progress_tick_secs: u32,
    #[serde(default)]
    pub has_elevenlabs_key: bool,
    #[serde(default)]
    pub has_deepgram_key: bool,
    #[serde(default)]
    pub has_gemini_key: bool,
    #[serde(default)]
    pub has_openai_key: bool,
    #[serde(default)]
    pub has_cartesia_key: bool,
    #[serde(default)]
    pub has_groq_key: bool,
    #[serde(default)]
    pub has_anthropic_key: bool,
    pub resolved_dictation_provider: DictationProvider,
    pub resolved_duet_provider: DuetProvider,
    pub resolved_polish_provider: PolishProvider,
    #[serde(default)]
    pub local_parakeet_available: bool,
    #[serde(default)]
    pub speaking_voice: VoiceTone,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_agent: Option<String>,
    #[serde(default = "default_true")]
    pub live_captions: bool,
    #[serde(default = "default_true")]
    pub save_calls_to_chat: bool,
}

/// Compact active-session glossary seeded into dictation STT and contextual polish.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceGlossaryView {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keyterms: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub teammates: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub works: Vec<String>,
}

/// Active dictation session opened by `voiceDictationStart`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceDictationSession {
    pub session_id: String,
    pub provider: DictationProvider,
    pub polish_provider: PolishProvider,
    pub sample_rate_hz: u32,
    pub channels: u8,
    pub encoding: VoiceAudioEncoding,
    pub glossary: VoiceGlossaryView,
    pub started_at: u64,
}

/// Acknowledgement returned for each audio chunk pushed to `voiceDictationAudio`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceDictationChunkResult {
    pub session_id: String,
    pub sequence: u64,
    pub bytes_accepted: u64,
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partial_text: Option<String>,
}

/// Final transcript returned by `voiceDictationStop`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceDictationResult {
    pub session_id: String,
    pub provider: DictationProvider,
    pub raw_text: String,
    pub polished_text: String,
    #[serde(default)]
    pub polish_applied: bool,
    pub polish_provider: PolishProvider,
    #[serde(default)]
    pub polish_ms: u64,
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(default)]
    pub cancelled: bool,
}

/// Active Live Duet session opened by `voiceDuetStart`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceDuetSession {
    pub session_id: String,
    pub provider: DuetProvider,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chief_agent_id: Option<String>,
    pub sample_rate_hz: u32,
    pub max_spoken_words: u32,
    pub progress_tick_secs: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<VoiceDuetTool>,
    pub glossary: VoiceGlossaryView,
    pub started_at: u64,
}

/// Summary returned when `voiceDuetStop` closes a Live Duet session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceDuetStopResult {
    pub session_id: String,
    pub stopped: bool,
    #[serde(default)]
    pub turns_completed: u32,
    #[serde(default)]
    pub compactions: u32,
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
}
