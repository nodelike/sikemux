//! Unified voice configuration, BYOK key management, provider registry, and Managed Voice Edge hook.
//!
//! Zero hardcoded org, department, or repository assumptions (Rule #134). Secret API keys stay on
//! disk or in environment variables and are never returned in `VoiceConfigView`.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use sikemux_calls::voice::VoiceConfigSetParams;
use sikemux_view::voice::{
    DictationProvider, DuetProvider, PolishProvider, VoiceConfigView, VoiceTone,
};

pub const DEFAULT_DUET_MAX_WORDS: u32 = 90;
pub const MIN_DUET_MAX_WORDS: u32 = 20;
pub const MAX_DUET_MAX_WORDS: u32 = 150;

pub const DEFAULT_DUET_PROGRESS_TICK_SECS: u32 = 12;
pub const MIN_DUET_PROGRESS_TICK_SECS: u32 = 5;
pub const MAX_DUET_PROGRESS_TICK_SECS: u32 = 30;

/// Extension hook implemented by `sikemux-ee` to supply Managed Sikemux Voice Edge routing and
/// short-lived auth without coupling MIT core to proprietary billing or edge infrastructure.
pub trait ManagedVoiceEdge: Send + Sync {
    fn edge_url(&self) -> Option<String>;
    fn auth_bearer(&self) -> Option<String>;

    fn supports_dictation(&self) -> bool {
        true
    }

    fn supports_duet(&self) -> bool {
        true
    }

    fn supports_polish(&self) -> bool {
        true
    }
}

/// Optional BYOK credentials persisted in `voice-config.json` (falling back to environment vars).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceProviderKeys {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elevenlabs: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deepgram: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gemini: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub openai: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cartesia: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub groq: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anthropic: Option<String>,
}

/// Persisted unified voice configuration shared by Desktop (Mac) and Mobile (iOS/Android) clients.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceConfig {
    #[serde(default)]
    pub dictation_provider: DictationProvider,
    #[serde(default)]
    pub duet_provider: DuetProvider,
    #[serde(default)]
    pub polish_provider: PolishProvider,
    #[serde(default = "default_true")]
    pub polish_enabled: bool,
    /// Optional Mac-only offline fallback via Parakeet CoreML; never used on phones or non-macOS.
    #[serde(default = "default_true")]
    pub local_mac_fallback: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub managed_edge_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
    #[serde(default = "default_duet_max_words")]
    pub duet_max_words: u32,
    #[serde(default = "default_duet_progress_tick_secs")]
    pub duet_progress_tick_secs: u32,
    #[serde(default)]
    pub speaking_voice: VoiceTone,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_agent: Option<String>,
    #[serde(default = "default_true")]
    pub live_captions: bool,
    #[serde(default = "default_true")]
    pub save_calls_to_chat: bool,
    #[serde(default)]
    pub keys: VoiceProviderKeys,
}

fn default_true() -> bool {
    true
}

fn default_duet_max_words() -> u32 {
    DEFAULT_DUET_MAX_WORDS
}

fn default_duet_progress_tick_secs() -> u32 {
    DEFAULT_DUET_PROGRESS_TICK_SECS
}

impl Default for VoiceConfig {
    fn default() -> Self {
        Self {
            dictation_provider: DictationProvider::Auto,
            duet_provider: DuetProvider::Auto,
            polish_provider: PolishProvider::Auto,
            polish_enabled: true,
            local_mac_fallback: true,
            managed_edge_url: None,
            locale: None,
            duet_max_words: DEFAULT_DUET_MAX_WORDS,
            duet_progress_tick_secs: DEFAULT_DUET_PROGRESS_TICK_SECS,
            speaking_voice: VoiceTone::Calm,
            default_agent: None,
            live_captions: true,
            save_calls_to_chat: true,
            keys: VoiceProviderKeys::default(),
        }
    }
}

/// Resolved provider keys and edge endpoints for a single voice invocation.
#[derive(Clone, Debug, Default)]
pub(crate) struct ResolvedSecrets {
    pub elevenlabs: Option<String>,
    pub deepgram: Option<String>,
    pub gemini: Option<String>,
    pub openai: Option<String>,
    pub cartesia: Option<String>,
    pub groq: Option<String>,
    pub anthropic: Option<String>,
    pub managed_edge_url: Option<String>,
    pub managed_edge_bearer: Option<String>,
    pub edge_supports_dictation: bool,
    pub edge_supports_duet: bool,
    pub edge_supports_polish: bool,
}

impl ResolvedSecrets {
    pub(crate) fn has_managed_edge(&self) -> bool {
        self.managed_edge_url
            .as_deref()
            .is_some_and(|url| !url.trim().is_empty())
    }
}

impl VoiceConfig {
    pub(crate) fn apply_update(&mut self, update: VoiceConfigSetParams) -> Result<(), String> {
        if let Some(provider) = update.dictation_provider {
            self.dictation_provider = provider;
        }
        if let Some(provider) = update.duet_provider {
            self.duet_provider = provider;
        }
        if let Some(provider) = update.polish_provider {
            self.polish_provider = provider;
        }
        if let Some(enabled) = update.polish_enabled {
            self.polish_enabled = enabled;
        }
        if let Some(fallback) = update.local_mac_fallback {
            self.local_mac_fallback = fallback;
        }
        if let Some(url) = update.managed_edge_url {
            let trimmed = url.trim();
            if trimmed.is_empty() {
                self.managed_edge_url = None;
            } else {
                validate_edge_url(trimmed)?;
                self.managed_edge_url = Some(trimmed.trim_end_matches('/').to_owned());
            }
        }
        if let Some(locale) = update.locale {
            self.locale = clean_optional(locale);
        }
        if let Some(max_words) = update.duet_max_words {
            self.duet_max_words = max_words.clamp(MIN_DUET_MAX_WORDS, MAX_DUET_MAX_WORDS);
        }
        if let Some(tick_secs) = update.duet_progress_tick_secs {
            self.duet_progress_tick_secs =
                tick_secs.clamp(MIN_DUET_PROGRESS_TICK_SECS, MAX_DUET_PROGRESS_TICK_SECS);
        }
        apply_secret(&mut self.keys.elevenlabs, update.elevenlabs_api_key);
        apply_secret(&mut self.keys.deepgram, update.deepgram_api_key);
        apply_secret(&mut self.keys.gemini, update.gemini_api_key);
        apply_secret(&mut self.keys.openai, update.openai_api_key);
        apply_secret(&mut self.keys.cartesia, update.cartesia_api_key);
        apply_secret(&mut self.keys.groq, update.groq_api_key);
        apply_secret(&mut self.keys.anthropic, update.anthropic_api_key);
        if let Some(tone) = update.speaking_voice {
            self.speaking_voice = tone;
        }
        if let Some(agent) = update.default_agent {
            self.default_agent = clean_optional(agent);
        }
        if let Some(captions) = update.live_captions {
            self.live_captions = captions;
        }
        if let Some(save) = update.save_calls_to_chat {
            self.save_calls_to_chat = save;
        }
        Ok(())
    }

    pub(crate) fn resolve_secrets(
        &self,
        edge: Option<&Arc<dyn ManagedVoiceEdge>>,
    ) -> ResolvedSecrets {
        let env_edge_url = env_non_empty(&["SIKEMUX_VOICE_EDGE_URL"]);
        let env_edge_token = env_non_empty(&["SIKEMUX_VOICE_EDGE_TOKEN"]);

        let (edge_url, edge_bearer, edge_dictation, edge_duet, edge_polish) = match edge {
            Some(hook) => (
                hook.edge_url()
                    .or_else(|| self.managed_edge_url.clone())
                    .or(env_edge_url),
                hook.auth_bearer().or(env_edge_token),
                hook.supports_dictation(),
                hook.supports_duet(),
                hook.supports_polish(),
            ),
            None => (
                self.managed_edge_url.clone().or(env_edge_url),
                env_edge_token,
                true,
                true,
                true,
            ),
        };

        ResolvedSecrets {
            elevenlabs: self
                .keys
                .elevenlabs
                .clone()
                .or_else(|| env_non_empty(&["ELEVENLABS_API_KEY"])),
            deepgram: self
                .keys
                .deepgram
                .clone()
                .or_else(|| env_non_empty(&["DEEPGRAM_API_KEY"])),
            gemini: self
                .keys
                .gemini
                .clone()
                .or_else(|| env_non_empty(&["GEMINI_API_KEY", "GOOGLE_API_KEY"])),
            openai: self
                .keys
                .openai
                .clone()
                .or_else(|| env_non_empty(&["OPENAI_API_KEY"])),
            cartesia: self
                .keys
                .cartesia
                .clone()
                .or_else(|| env_non_empty(&["CARTESIA_API_KEY"])),
            groq: self
                .keys
                .groq
                .clone()
                .or_else(|| env_non_empty(&["GROQ_API_KEY"])),
            anthropic: self
                .keys
                .anthropic
                .clone()
                .or_else(|| env_non_empty(&["ANTHROPIC_API_KEY"])),
            managed_edge_url: edge_url.map(|url| url.trim_end_matches('/').to_owned()),
            managed_edge_bearer: edge_bearer,
            edge_supports_dictation: edge_dictation,
            edge_supports_duet: edge_duet,
            edge_supports_polish: edge_polish,
        }
    }

    pub(crate) fn to_view(
        &self,
        edge: Option<&Arc<dyn ManagedVoiceEdge>>,
        parakeet_installed: bool,
    ) -> VoiceConfigView {
        let secrets = self.resolve_secrets(edge);
        let parakeet_ready = local_parakeet_available(self.local_mac_fallback, parakeet_installed);
        let resolved_dictation = VoiceProviderRegistry::resolve_dictation(
            self.dictation_provider,
            None,
            &secrets,
            parakeet_ready,
        );
        let resolved_duet = VoiceProviderRegistry::resolve_duet(self.duet_provider, None, &secrets);
        let resolved_polish = VoiceProviderRegistry::resolve_polish(
            self.polish_provider,
            self.polish_enabled,
            &secrets,
        );

        VoiceConfigView {
            dictation_provider: self.dictation_provider,
            duet_provider: self.duet_provider,
            polish_provider: self.polish_provider,
            polish_enabled: self.polish_enabled,
            local_mac_fallback: self.local_mac_fallback,
            managed_edge_url: secrets.managed_edge_url.clone(),
            managed_edge_configured: secrets.has_managed_edge(),
            locale: self.locale.clone(),
            duet_max_words: self.duet_max_words,
            duet_progress_tick_secs: self.duet_progress_tick_secs,
            has_elevenlabs_key: secrets.elevenlabs.is_some(),
            has_deepgram_key: secrets.deepgram.is_some(),
            has_gemini_key: secrets.gemini.is_some(),
            has_openai_key: secrets.openai.is_some(),
            has_cartesia_key: secrets.cartesia.is_some(),
            has_groq_key: secrets.groq.is_some(),
            has_anthropic_key: secrets.anthropic.is_some(),
            resolved_dictation_provider: resolved_dictation,
            resolved_duet_provider: resolved_duet,
            resolved_polish_provider: resolved_polish,
            local_parakeet_available: parakeet_ready,
            speaking_voice: self.speaking_voice,
            default_agent: self.default_agent.clone(),
            live_captions: self.live_captions,
            save_calls_to_chat: self.save_calls_to_chat,
        }
    }
}

/// Deterministic provider selector across Managed Voice Edge, BYOK cloud engines, and optional
/// offline Mac Parakeet CoreML fallback.
pub(crate) struct VoiceProviderRegistry;

impl VoiceProviderRegistry {
    pub(crate) fn resolve_dictation(
        configured: DictationProvider,
        requested: Option<DictationProvider>,
        secrets: &ResolvedSecrets,
        local_parakeet_ready: bool,
    ) -> DictationProvider {
        let target = requested.unwrap_or(configured);
        if target != DictationProvider::Auto {
            return target;
        }
        if secrets.has_managed_edge() && secrets.edge_supports_dictation {
            return DictationProvider::ManagedEdge;
        }
        if secrets.elevenlabs.is_some() {
            return DictationProvider::ElevenLabsScribe;
        }
        if secrets.deepgram.is_some() {
            return DictationProvider::DeepgramNova3;
        }
        if local_parakeet_ready {
            return DictationProvider::LocalParakeet;
        }
        DictationProvider::ElevenLabsScribe
    }

    pub(crate) fn resolve_duet(
        configured: DuetProvider,
        requested: Option<DuetProvider>,
        secrets: &ResolvedSecrets,
    ) -> DuetProvider {
        let target = requested.unwrap_or(configured);
        if target != DuetProvider::Auto {
            return target;
        }
        if secrets.has_managed_edge() && secrets.edge_supports_duet {
            return DuetProvider::ManagedEdge;
        }
        if secrets.gemini.is_some() {
            return DuetProvider::GeminiLive;
        }
        if secrets.deepgram.is_some() && secrets.cartesia.is_some() {
            return DuetProvider::DeepgramFluxCartesia;
        }
        if secrets.openai.is_some() {
            return DuetProvider::OpenAiRealtime;
        }
        DuetProvider::GeminiLive
    }

    pub(crate) fn resolve_polish(
        configured: PolishProvider,
        enabled: bool,
        secrets: &ResolvedSecrets,
    ) -> PolishProvider {
        if !enabled || configured == PolishProvider::Disabled {
            return PolishProvider::Disabled;
        }
        if configured != PolishProvider::Auto {
            return configured;
        }
        if secrets.has_managed_edge() && secrets.edge_supports_polish {
            return PolishProvider::ManagedEdge;
        }
        if secrets.groq.is_some() {
            return PolishProvider::GroqFast;
        }
        if secrets.gemini.is_some() {
            return PolishProvider::GeminiFlash;
        }
        if secrets.openai.is_some() {
            return PolishProvider::OpenAiMini;
        }
        if secrets.anthropic.is_some() {
            return PolishProvider::AnthropicHaiku;
        }
        PolishProvider::LocalCleanup
    }
}

pub(crate) fn local_parakeet_available(local_mac_fallback: bool, parakeet_installed: bool) -> bool {
    let platform_supported = cfg!(target_os = "macos")
        || std::env::var_os("SIKEMUX_VOICE_EXECUTABLE").is_some_and(|v| !v.is_empty());
    platform_supported && local_mac_fallback && parakeet_installed
}

fn validate_edge_url(raw: &str) -> Result<(), String> {
    let parsed = url::Url::parse(raw).map_err(|err| format!("invalid managedEdgeUrl: {err}"))?;
    match parsed.scheme() {
        "https" => Ok(()),
        "http" if matches!(parsed.host_str(), Some("127.0.0.1" | "localhost" | "::1")) => Ok(()),
        other => Err(format!(
            "managedEdgeUrl must use https (or http on localhost), got {other}"
        )),
    }
}

fn clean_optional(value: String) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn apply_secret(slot: &mut Option<String>, incoming: Option<String>) {
    if let Some(raw) = incoming {
        *slot = clean_optional(raw);
    }
}

fn env_non_empty(names: &[&str]) -> Option<String> {
    names.iter().find_map(|name| {
        std::env::var(name)
            .ok()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
    })
}
