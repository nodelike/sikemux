//! Wispr-grade dictation pipeline: audio buffering/streaming, cloud STT dispatch (ElevenLabs
//! Scribe v2 Realtime / Deepgram Nova-3 / Managed Voice Edge / optional offline Mac Parakeet),
//! and a fast (<150 ms target) contextual polish pass seeded with `SessionGlossary`.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde_json::{json, Value};
use sikemux_view::voice::{DictationProvider, PolishProvider, VoiceAudioEncoding};

use super::config::ResolvedSecrets;
use super::glossary::SessionGlossary;
use super::local_parakeet::LocalParakeetRunner;

pub const DEFAULT_SAMPLE_RATE_HZ: u32 = 16_000;
pub const DEFAULT_CHANNELS: u8 = 1;
/// Hard ceiling for a single dictation buffer (32 MiB ~= 17 minutes of 16 kHz mono PCM16).
pub const MAX_SESSION_AUDIO_BYTES: usize = 32 * 1024 * 1024;
const STT_TIMEOUT: Duration = Duration::from_secs(15);
const POLISH_TIMEOUT: Duration = Duration::from_millis(1_500);

#[derive(Clone, Debug)]
pub(crate) struct DictationSessionState {
    pub session_id: String,
    pub provider: DictationProvider,
    pub polish_provider: PolishProvider,
    pub sample_rate_hz: u32,
    pub channels: u8,
    pub encoding: VoiceAudioEncoding,
    pub locale: Option<String>,
    pub polish_enabled: bool,
    pub glossary: SessionGlossary,
    pub started_at: u64,
    pub audio_bytes: Vec<u8>,
    pub last_sequence: u64,
    pub partial_hints: Vec<String>,
    pub latest_partial: Option<String>,
    pub last_partial_bytes: usize,
    pub partial_in_flight: bool,
}

impl DictationSessionState {
    pub(crate) fn estimated_duration_ms(&self) -> u64 {
        match self.encoding {
            VoiceAudioEncoding::Pcm16le => {
                let bytes_per_sec =
                    u64::from(self.sample_rate_hz.max(1)) * u64::from(self.channels.max(1)) * 2;
                (self.audio_bytes.len() as u64).saturating_mul(1_000) / bytes_per_sec.max(1)
            }
            VoiceAudioEncoding::Wav => {
                let payload = self.audio_bytes.len().saturating_sub(44) as u64;
                let bytes_per_sec =
                    u64::from(self.sample_rate_hz.max(1)) * u64::from(self.channels.max(1)) * 2;
                payload.saturating_mul(1_000) / bytes_per_sec.max(1)
            }
            VoiceAudioEncoding::Opus | VoiceAudioEncoding::Webm => {
                // Approximate duration at ~32 kbps when compressed chunks are buffered.
                (self.audio_bytes.len() as u64).saturating_mul(1_000) / 4_000
            }
        }
    }

    pub(crate) fn append_chunk(
        &mut self,
        audio_base64: &str,
        sequence: u64,
        transcript_hint: Option<String>,
    ) -> Result<(u64, u64), String> {
        let decoded = if audio_base64.trim().is_empty() {
            Vec::new()
        } else {
            base64::engine::general_purpose::STANDARD
                .decode(audio_base64.trim())
                .map_err(|err| format!("invalid base64 audio chunk: {err}"))?
        };
        let next_len = self.audio_bytes.len().saturating_add(decoded.len());
        if next_len > MAX_SESSION_AUDIO_BYTES {
            return Err("dictation audio buffer exceeded 32 MiB limit".to_owned());
        }
        self.audio_bytes.extend_from_slice(&decoded);
        self.last_sequence = self.last_sequence.max(sequence);
        if let Some(hint) = transcript_hint
            .map(|text| text.trim().to_owned())
            .filter(|text| !text.is_empty())
        {
            self.partial_hints.push(hint);
        }
        Ok((decoded.len() as u64, self.estimated_duration_ms()))
    }
}

/// Realtime WebSocket endpoint descriptor for streaming dictation sessions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DictationStreamEndpoint {
    pub provider: DictationProvider,
    pub ws_url: String,
    pub model: &'static str,
}

pub fn realtime_stream_endpoint(
    provider: DictationProvider,
    sample_rate_hz: u32,
    locale: Option<&str>,
    edge_url: Option<&str>,
) -> Option<DictationStreamEndpoint> {
    match provider {
        DictationProvider::ElevenLabsScribe => Some(DictationStreamEndpoint {
            provider,
            ws_url: format!(
                "wss://api.elevenlabs.io/v1/speech-to-text/realtime?model_id=scribe_v2_realtime&audio_format=pcm_{sample_rate_hz}"
            ),
            model: "scribe_v2_realtime",
        }),
        DictationProvider::DeepgramNova3 => {
            let mut ws_url = format!(
                "wss://api.deepgram.com/v1/listen?model=nova-3&encoding=linear16&sample_rate={sample_rate_hz}&smart_format=true&punctuate=true&interim_results=true"
            );
            if let Some(lang) = locale.filter(|l| !l.trim().is_empty()) {
                ws_url.push_str("&language=");
                ws_url.push_str(lang.trim());
            }
            Some(DictationStreamEndpoint {
                provider,
                ws_url,
                model: "nova-3",
            })
        }
        DictationProvider::ManagedEdge => edge_url.map(|base| {
            let ws_base = base
                .replacen("https://", "wss://", 1)
                .replacen("http://", "ws://", 1);
            DictationStreamEndpoint {
                provider,
                ws_url: format!("{ws_base}/v1/voice/dictation/stream"),
                model: "sikemux-voice-edge",
            }
        }),
        DictationProvider::LocalParakeet | DictationProvider::Auto => None,
    }
}

/// Wraps raw little-endian 16-bit PCM in a minimal 44-byte RIFF/WAVE header.
pub(crate) fn wrap_pcm16le_as_wav(pcm: &[u8], sample_rate_hz: u32, channels: u8) -> Vec<u8> {
    let channels_u16 = u16::from(channels.max(1));
    let byte_rate = sample_rate_hz
        .saturating_mul(u32::from(channels_u16))
        .saturating_mul(2);
    let block_align = channels_u16.saturating_mul(2);
    let data_len = u32::try_from(pcm.len()).unwrap_or(u32::MAX);
    let riff_len = 36u32.saturating_add(data_len);

    let mut out = Vec::with_capacity(44 + pcm.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_len.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&channels_u16.to_le_bytes());
    out.extend_from_slice(&sample_rate_hz.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    out.extend_from_slice(pcm);
    out
}

/// Transcribes buffered session audio through the resolved dictation provider.
pub(crate) async fn transcribe_audio(
    http: &reqwest::Client,
    local_parakeet: &Arc<LocalParakeetRunner>,
    data_dir: Option<&Path>,
    local_mac_fallback: bool,
    session: &DictationSessionState,
    secrets: &ResolvedSecrets,
    transcript_override: Option<&str>,
) -> Result<String, String> {
    if let Some(text) = transcript_override
        .map(str::trim)
        .filter(|text| !text.is_empty())
    {
        return Ok(text.to_owned());
    }

    if session.audio_bytes.is_empty() {
        if !session.partial_hints.is_empty() {
            return Ok(session.partial_hints.join(" "));
        }
        return Ok(String::new());
    }

    match session.provider {
        DictationProvider::ManagedEdge => transcribe_managed_edge(http, session, secrets).await,
        DictationProvider::ElevenLabsScribe => {
            transcribe_elevenlabs(http, session, secrets, local_mac_fallback).await
        }
        DictationProvider::DeepgramNova3 => transcribe_deepgram(http, session, secrets).await,
        DictationProvider::LocalParakeet => {
            transcribe_local_parakeet(local_parakeet, data_dir, session).await
        }
        DictationProvider::Auto => {
            Err("dictation provider must be resolved before transcription".to_owned())
        }
    }
}

async fn transcribe_managed_edge(
    http: &reqwest::Client,
    session: &DictationSessionState,
    secrets: &ResolvedSecrets,
) -> Result<String, String> {
    let base = secrets
        .managed_edge_url
        .as_deref()
        .ok_or_else(|| "Managed Voice Edge URL is not configured.".to_owned())?;
    let endpoint = format!("{base}/v1/voice/dictation");
    let body = json!({
        "audioBase64": base64::engine::general_purpose::STANDARD.encode(&session.audio_bytes),
        "encoding": session.encoding.as_str(),
        "sampleRateHz": session.sample_rate_hz,
        "channels": session.channels,
        "locale": session.locale,
        "keyterms": session.glossary.stt_keyterms(80),
    });

    let mut request = http.post(endpoint).timeout(STT_TIMEOUT).json(&body);
    if let Some(bearer) = secrets.managed_edge_bearer.as_deref() {
        request = request.bearer_auth(bearer);
    }
    let response = request
        .send()
        .await
        .map_err(|err| format!("Managed Voice Edge request failed: {err}"))?;
    let status = response.status();
    let payload: Value = response
        .json()
        .await
        .map_err(|err| format!("Managed Voice Edge returned invalid JSON: {err}"))?;
    if !status.is_success() {
        let detail = payload
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("request failed");
        return Err(format!(
            "Managed Voice Edge HTTP {}: {detail}",
            status.as_u16()
        ));
    }
    Ok(payload
        .get("text")
        .or_else(|| payload.get("transcript"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_owned())
}

async fn transcribe_elevenlabs(
    http: &reqwest::Client,
    session: &DictationSessionState,
    secrets: &ResolvedSecrets,
    local_mac_fallback: bool,
) -> Result<String, String> {
    let api_key = secrets.elevenlabs.as_deref().ok_or_else(|| {
        if cfg!(target_os = "macos") && local_mac_fallback {
            "No dictation engine is ready on this host. Download the local Mac speech model in Sikemux or add an ElevenLabs/Deepgram API key in voice settings."
                .to_owned()
        } else {
            "ElevenLabs API key is not configured. Add an ElevenLabs or Deepgram key in voice settings."
                .to_owned()
        }
    })?;

    let (audio_bytes, filename, content_type) = match session.encoding {
        VoiceAudioEncoding::Pcm16le => (
            wrap_pcm16le_as_wav(
                &session.audio_bytes,
                session.sample_rate_hz,
                session.channels,
            ),
            "dictation.wav",
            "audio/wav",
        ),
        VoiceAudioEncoding::Wav => (session.audio_bytes.clone(), "dictation.wav", "audio/wav"),
        VoiceAudioEncoding::Opus => (session.audio_bytes.clone(), "dictation.ogg", "audio/ogg"),
        VoiceAudioEncoding::Webm => (session.audio_bytes.clone(), "dictation.webm", "audio/webm"),
    };

    let boundary = format!("----sikemux-voice-{}", session.session_id);
    let mut fields: Vec<(String, String)> = vec![
        ("model_id".to_owned(), "scribe_v2".to_owned()),
        ("tag_audio_events".to_owned(), "false".to_owned()),
    ];
    if let Some(locale) = session.locale.as_deref() {
        fields.push(("language_code".to_owned(), locale.to_owned()));
    }
    let keyterms = session.glossary.stt_keyterms(80);
    if !keyterms.is_empty() {
        if let Ok(encoded) = serde_json::to_string(&keyterms) {
            fields.push(("keyterms".to_owned(), encoded));
        }
    }

    let body = build_multipart_body(
        &boundary,
        &fields,
        "file",
        filename,
        content_type,
        &audio_bytes,
    );
    let response = http
        .post("https://api.elevenlabs.io/v1/speech-to-text")
        .timeout(STT_TIMEOUT)
        .header("xi-api-key", api_key)
        .header(
            reqwest::header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(body)
        .send()
        .await
        .map_err(|err| format!("ElevenLabs Scribe request failed: {err}"))?;

    let status = response.status();
    let payload: Value = response
        .json()
        .await
        .map_err(|err| format!("ElevenLabs Scribe returned invalid JSON: {err}"))?;
    if !status.is_success() {
        let detail = payload
            .pointer("/detail/message")
            .or_else(|| payload.get("detail"))
            .and_then(Value::as_str)
            .unwrap_or("request failed");
        return Err(format!(
            "ElevenLabs Scribe HTTP {}: {detail}",
            status.as_u16()
        ));
    }
    Ok(payload
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_owned())
}

async fn transcribe_deepgram(
    http: &reqwest::Client,
    session: &DictationSessionState,
    secrets: &ResolvedSecrets,
) -> Result<String, String> {
    let api_key = secrets.deepgram.as_deref().ok_or_else(|| {
        "Deepgram API key is not configured. Add a Deepgram or ElevenLabs key in voice settings."
            .to_owned()
    })?;

    let mut endpoint = url::Url::parse("https://api.deepgram.com/v1/listen")
        .map_err(|err| format!("invalid Deepgram endpoint: {err}"))?;
    {
        let mut pairs = endpoint.query_pairs_mut();
        pairs.append_pair("model", "nova-3");
        pairs.append_pair("smart_format", "true");
        pairs.append_pair("punctuate", "true");
        if session.encoding == VoiceAudioEncoding::Pcm16le {
            pairs.append_pair("encoding", "linear16");
            pairs.append_pair("sample_rate", &session.sample_rate_hz.to_string());
            pairs.append_pair("channels", &session.channels.max(1).to_string());
        }
        if let Some(locale) = session.locale.as_deref() {
            pairs.append_pair("language", locale);
        }
        for term in session.glossary.stt_keyterms(80) {
            pairs.append_pair("keyterm", &term);
        }
    }

    let response = http
        .post(endpoint)
        .timeout(STT_TIMEOUT)
        .header(reqwest::header::AUTHORIZATION, format!("Token {api_key}"))
        .header(reqwest::header::CONTENT_TYPE, session.encoding.mime_type())
        .body(session.audio_bytes.clone())
        .send()
        .await
        .map_err(|err| format!("Deepgram Nova-3 request failed: {err}"))?;

    let status = response.status();
    let payload: Value = response
        .json()
        .await
        .map_err(|err| format!("Deepgram Nova-3 returned invalid JSON: {err}"))?;
    if !status.is_success() {
        let detail = payload
            .get("err_msg")
            .or_else(|| payload.get("message"))
            .and_then(Value::as_str)
            .unwrap_or("request failed");
        return Err(format!(
            "Deepgram Nova-3 HTTP {}: {detail}",
            status.as_u16()
        ));
    }

    Ok(payload
        .pointer("/results/channels/0/alternatives/0/transcript")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_owned())
}

async fn transcribe_local_parakeet(
    runner: &Arc<LocalParakeetRunner>,
    data_dir: Option<&Path>,
    session: &DictationSessionState,
) -> Result<String, String> {
    let runner = Arc::clone(runner);
    let data_dir = data_dir.map(Path::to_path_buf);
    let audio_bytes = session.audio_bytes.clone();
    let sample_rate_hz = session.sample_rate_hz;
    let channels = session.channels;
    let encoding = session.encoding;
    sikemux_base::runtime::spawn_blocking(move || {
        runner.transcribe_audio_bytes(
            data_dir.as_deref(),
            &audio_bytes,
            sample_rate_hz,
            channels,
            encoding,
        )
    })
    .await
    .map_err(|err| format!("local Parakeet transcription task failed: {err}"))?
}

fn build_multipart_body(
    boundary: &str,
    fields: &[(String, String)],
    file_field: &str,
    filename: &str,
    content_type: &str,
    file_bytes: &[u8],
) -> Vec<u8> {
    let mut body = Vec::with_capacity(file_bytes.len() + 512);
    for (name, value) in fields {
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        body.extend_from_slice(
            format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n").as_bytes(),
        );
        body.extend_from_slice(value.as_bytes());
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(
        format!(
            "Content-Disposition: form-data; name=\"{file_field}\"; filename=\"{filename}\"\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(format!("Content-Type: {content_type}\r\n\r\n").as_bytes());
    body.extend_from_slice(file_bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    body
}

/// Output of the fast contextual polish pass.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PolishOutput {
    pub text: String,
    pub applied: bool,
    pub provider: PolishProvider,
    pub elapsed_ms: u64,
}

/// Builds the concise (<150 ms target) Wispr-grade polish system prompt seeded with `SessionGlossary`.
pub(crate) fn build_polish_system_prompt(glossary: &SessionGlossary) -> String {
    let vocab = glossary.polish_prompt_block();
    let mut prompt = String::from(
        "Clean up raw dictated text into ready-to-send prose. \
         Remove filler words (um, uh, er, like) and false starts or self-corrections (e.g. 'scratch that', 'wait no'). \
         Preserve the speaker's exact tone, meaning, technical identifiers, filenames, and @mentions. \
         Use normal punctuation (never em dashes). Return ONLY the cleaned text with zero commentary.",
    );
    if !vocab.is_empty() {
        prompt.push_str("\n\nActive session vocabulary (prefer these exact spellings):\n");
        prompt.push_str(&vocab);
    }
    prompt
}

/// Runs the contextual polish pass with fast fallback to deterministic local cleanup on timeout or error.
pub(crate) async fn polish_transcript(
    http: &reqwest::Client,
    raw_text: &str,
    provider: PolishProvider,
    glossary: &SessionGlossary,
    draft_context: Option<&str>,
    secrets: &ResolvedSecrets,
) -> PolishOutput {
    let started = Instant::now();
    let trimmed = raw_text.trim();
    if trimmed.is_empty() || provider == PolishProvider::Disabled {
        return PolishOutput {
            text: trimmed.to_owned(),
            applied: false,
            provider,
            elapsed_ms: started.elapsed().as_millis() as u64,
        };
    }

    let remote_result = match provider {
        PolishProvider::Disabled | PolishProvider::Auto | PolishProvider::LocalCleanup => None,
        PolishProvider::ManagedEdge => {
            polish_via_managed_edge(http, trimmed, glossary, draft_context, secrets)
                .await
                .ok()
        }
        PolishProvider::GroqFast => polish_via_openai_compatible(
            http,
            "https://api.groq.com/openai/v1/chat/completions",
            "llama-3.1-8b-instant",
            secrets.groq.as_deref(),
            trimmed,
            glossary,
            draft_context,
        )
        .await
        .ok(),
        PolishProvider::OpenAiMini => polish_via_openai_compatible(
            http,
            "https://api.openai.com/v1/chat/completions",
            "gpt-4o-mini",
            secrets.openai.as_deref(),
            trimmed,
            glossary,
            draft_context,
        )
        .await
        .ok(),
        PolishProvider::GeminiFlash => {
            polish_via_gemini(http, trimmed, glossary, draft_context, secrets)
                .await
                .ok()
        }
        PolishProvider::AnthropicHaiku => {
            polish_via_anthropic(http, trimmed, glossary, draft_context, secrets)
                .await
                .ok()
        }
    };

    if let Some(cleaned) = remote_result.filter(|text| !text.trim().is_empty()) {
        let normalized = sanitize_polished_output(&cleaned, glossary);
        return PolishOutput {
            text: normalized,
            applied: true,
            provider,
            elapsed_ms: started.elapsed().as_millis() as u64,
        };
    }

    let cleaned = local_cleanup(trimmed, glossary);
    let applied = cleaned != trimmed;
    PolishOutput {
        text: cleaned,
        applied,
        provider: PolishProvider::LocalCleanup,
        elapsed_ms: started.elapsed().as_millis() as u64,
    }
}

async fn polish_via_managed_edge(
    http: &reqwest::Client,
    raw_text: &str,
    glossary: &SessionGlossary,
    draft_context: Option<&str>,
    secrets: &ResolvedSecrets,
) -> Result<String, String> {
    let base = secrets
        .managed_edge_url
        .as_deref()
        .ok_or_else(|| "Managed Voice Edge URL missing".to_owned())?;
    let mut request = http
        .post(format!("{base}/v1/voice/polish"))
        .timeout(POLISH_TIMEOUT)
        .json(&json!({
            "rawText": raw_text,
            "draftContext": draft_context,
            "glossary": glossary.to_view(),
        }));
    if let Some(bearer) = secrets.managed_edge_bearer.as_deref() {
        request = request.bearer_auth(bearer);
    }
    let response = request.send().await.map_err(|err| err.to_string())?;
    if !response.status().is_success() {
        return Err(format!("edge polish status {}", response.status()));
    }
    let payload: Value = response.json().await.map_err(|err| err.to_string())?;
    payload
        .get("polishedText")
        .or_else(|| payload.get("text"))
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| "missing polishedText".to_owned())
}

async fn polish_via_openai_compatible(
    http: &reqwest::Client,
    url: &str,
    model: &str,
    api_key: Option<&str>,
    raw_text: &str,
    glossary: &SessionGlossary,
    draft_context: Option<&str>,
) -> Result<String, String> {
    let api_key = api_key.ok_or_else(|| "missing API key".to_owned())?;
    let system_prompt = build_polish_system_prompt(glossary);
    let user_prompt = build_polish_user_prompt(raw_text, draft_context);
    let response = http
        .post(url)
        .timeout(POLISH_TIMEOUT)
        .bearer_auth(api_key)
        .json(&json!({
            "model": model,
            "temperature": 0.0,
            "max_tokens": 512,
            "messages": [
                { "role": "system", "content": system_prompt },
                { "role": "user", "content": user_prompt },
            ],
        }))
        .send()
        .await
        .map_err(|err| err.to_string())?;
    if !response.status().is_success() {
        return Err(format!("polish HTTP {}", response.status()));
    }
    let payload: Value = response.json().await.map_err(|err| err.to_string())?;
    payload
        .pointer("/choices/0/message/content")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| "missing polish content".to_owned())
}

async fn polish_via_gemini(
    http: &reqwest::Client,
    raw_text: &str,
    glossary: &SessionGlossary,
    draft_context: Option<&str>,
    secrets: &ResolvedSecrets,
) -> Result<String, String> {
    let api_key = secrets
        .gemini
        .as_deref()
        .ok_or_else(|| "missing Gemini key".to_owned())?;
    let url = format!(
        "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-flash-lite:generateContent?key={api_key}"
    );
    let system_prompt = build_polish_system_prompt(glossary);
    let user_prompt = build_polish_user_prompt(raw_text, draft_context);
    let response = http
        .post(url)
        .timeout(POLISH_TIMEOUT)
        .json(&json!({
            "system_instruction": { "parts": [{ "text": system_prompt }] },
            "contents": [{ "role": "user", "parts": [{ "text": user_prompt }] }],
            "generationConfig": { "temperature": 0.0, "maxOutputTokens": 512 },
        }))
        .send()
        .await
        .map_err(|err| err.to_string())?;
    if !response.status().is_success() {
        return Err(format!("Gemini polish HTTP {}", response.status()));
    }
    let payload: Value = response.json().await.map_err(|err| err.to_string())?;
    payload
        .pointer("/candidates/0/content/parts/0/text")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| "missing Gemini polish text".to_owned())
}

async fn polish_via_anthropic(
    http: &reqwest::Client,
    raw_text: &str,
    glossary: &SessionGlossary,
    draft_context: Option<&str>,
    secrets: &ResolvedSecrets,
) -> Result<String, String> {
    let api_key = secrets
        .anthropic
        .as_deref()
        .ok_or_else(|| "missing Anthropic key".to_owned())?;
    let system_prompt = build_polish_system_prompt(glossary);
    let user_prompt = build_polish_user_prompt(raw_text, draft_context);
    let response = http
        .post("https://api.anthropic.com/v1/messages")
        .timeout(POLISH_TIMEOUT)
        .header("x-api-key", api_key)
        .header("anthropic-version", "2023-06-01")
        .json(&json!({
            "model": "claude-3-5-haiku-latest",
            "max_tokens": 512,
            "temperature": 0.0,
            "system": system_prompt,
            "messages": [{ "role": "user", "content": user_prompt }],
        }))
        .send()
        .await
        .map_err(|err| err.to_string())?;
    if !response.status().is_success() {
        return Err(format!("Anthropic polish HTTP {}", response.status()));
    }
    let payload: Value = response.json().await.map_err(|err| err.to_string())?;
    payload
        .pointer("/content/0/text")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| "missing Anthropic polish text".to_owned())
}

fn build_polish_user_prompt(raw_text: &str, draft_context: Option<&str>) -> String {
    match draft_context.map(str::trim).filter(|ctx| !ctx.is_empty()) {
        Some(ctx) => format!("Preceding draft context:\n{ctx}\n\nRaw dictation:\n{raw_text}"),
        None => raw_text.to_owned(),
    }
}

/// Deterministic zero-latency cleanup that strips spoken fillers, handles explicit self-corrections,
/// restores `@Teammate` mentions and glossary casing, and removes em dashes.
pub(crate) fn local_cleanup(raw: &str, glossary: &SessionGlossary) -> String {
    let mut text = apply_self_corrections(raw);
    text = strip_fillers(&text);
    text = restore_mentions(&text, &glossary.teammates);
    text = restore_glossary_casing(&text, glossary);
    sanitize_polished_output(&text, glossary)
}

fn sanitize_polished_output(input: &str, glossary: &SessionGlossary) -> String {
    let no_em_dash = input.replace(" — ", ", ").replace('—', ", ");
    let collapsed = collapse_punctuation_spacing(&no_em_dash);
    let restored = restore_mentions(&collapsed, &glossary.teammates);
    capitalize_sentence_start(restored.trim())
}

fn apply_self_corrections(input: &str) -> String {
    let lower = input.to_lowercase();
    for marker in [
        "scratch that,",
        "scratch that.",
        "scratch that ",
        "never mind,",
        "never mind.",
        "wait no,",
        "wait no ",
        "actually scratch that",
    ] {
        if let Some(pos) = lower.rfind(marker) {
            if let Some(after) = input.get(pos + marker.len()..).map(str::trim) {
                if !after.is_empty() {
                    return after.to_owned();
                }
            }
        }
    }
    input.to_owned()
}

fn strip_fillers(input: &str) -> String {
    const FILLERS: &[&str] = &["um", "umm", "uh", "uhh", "er", "erm", "hmm", "ah"];
    let mut out = Vec::new();
    for token in input.split_whitespace() {
        let stripped = token.trim_matches(|ch: char| matches!(ch, ',' | '.' | ';' | ':'));
        let lower = stripped.to_lowercase();
        if FILLERS.contains(&lower.as_str()) {
            continue;
        }
        out.push(token);
    }
    out.join(" ")
}

fn restore_mentions(input: &str, teammates: &[String]) -> String {
    if teammates.is_empty() {
        return input.to_owned();
    }
    let words: Vec<&str> = input.split_whitespace().collect();
    let mut out: Vec<String> = Vec::with_capacity(words.len());
    let mut idx = 0usize;
    while let Some(&word) = words.get(idx) {
        // Match spoken "at Chief" -> "@Chief"
        if word.eq_ignore_ascii_case("at") {
            if let Some(&next_word) = words.get(idx + 1) {
                let (core, trail) = split_trailing_punct(next_word);
                if let Some(canonical) = find_teammate(core, teammates) {
                    out.push(format!("{canonical}{trail}"));
                    idx += 2;
                    continue;
                }
            }
        }
        // Match "@chief" -> "@Chief"
        if let Some(rest) = word.strip_prefix('@') {
            let (core, trail) = split_trailing_punct(rest);
            if let Some(canonical) = find_teammate(core, teammates) {
                out.push(format!("{canonical}{trail}"));
                idx += 1;
                continue;
            }
        }
        out.push(word.to_owned());
        idx += 1;
    }
    out.join(" ")
}

fn restore_glossary_casing(input: &str, glossary: &SessionGlossary) -> String {
    if glossary.files.is_empty() && glossary.keyterms.is_empty() {
        return input.to_owned();
    }
    let mut lookup = Vec::new();
    for file in &glossary.files {
        lookup.push(file.as_str());
    }
    for term in &glossary.keyterms {
        if !term.starts_with('@') && !term.contains(' ') {
            lookup.push(term.as_str());
        }
    }
    let mut out = Vec::new();
    for word in input.split_whitespace() {
        let (lead, rest) = split_leading_punct(word);
        let (core, trail) = split_trailing_punct(rest);
        if let Some(canonical) = lookup
            .iter()
            .find(|candidate| candidate.eq_ignore_ascii_case(core) && **candidate != core)
        {
            out.push(format!("{lead}{canonical}{trail}"));
        } else {
            out.push(word.to_owned());
        }
    }
    out.join(" ")
}

fn find_teammate<'a>(bare: &str, teammates: &'a [String]) -> Option<&'a str> {
    teammates.iter().find_map(|entry| {
        entry
            .strip_prefix('@')
            .filter(|name| name.eq_ignore_ascii_case(bare))
            .map(|_| entry.as_str())
    })
}

fn split_leading_punct(token: &str) -> (&str, &str) {
    let idx = token
        .find(|ch: char| !matches!(ch, '(' | '[' | '"' | '\'' | '`'))
        .unwrap_or(token.len());
    token.split_at(idx)
}

fn split_trailing_punct(token: &str) -> (&str, &str) {
    let end = token
        .char_indices()
        .rfind(|&(_, ch)| {
            !matches!(
                ch,
                ',' | '.' | '?' | '!' | ';' | ':' | ')' | ']' | '"' | '\''
            )
        })
        .map_or(0, |(pos, ch)| pos + ch.len_utf8());
    token.split_at(end)
}

fn collapse_punctuation_spacing(input: &str) -> String {
    let collapsed = input.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed
        .replace(" ,", ",")
        .replace(" .", ".")
        .replace(" ?", "?")
        .replace(" !", "!")
        .replace(" :", ":")
        .replace(" ;", ";")
}

fn capitalize_sentence_start(input: &str) -> String {
    let mut chars = input.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    if first.is_ascii_lowercase() {
        let mut out = String::with_capacity(input.len());
        out.push(first.to_ascii_uppercase());
        out.push_str(chars.as_str());
        out
    } else {
        input.to_owned()
    }
}
