//! Host-local Parakeet CoreML transcription via the `sikemux-voice` helper binary.
//!
//! Shares the same Parakeet CoreML model directory and helper executable that the Mac app uses,
//! keeping a warm persistent helper process when supported (`transcribeFile`) and falling back
//! transparently to oneshot `--transcribe <wav> --models <dir>` for older helper binaries.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use sikemux_process::command::{Child, ChildStdin, ChildStdout, Command, Stdio};
use sikemux_process::sync::Locked;
use sikemux_view::voice::VoiceAudioEncoding;

use super::polish::wrap_pcm16le_as_wav;

const ASR_FOLDER: &str = "parakeet-tdt-0.6b-v3";
const ASR_SENTINEL: &str = "Encoder.mlmodelc";
const HELPER_NAME: &str = "sikemux-voice";
const HELPER_ENV: &str = "SIKEMUX_VOICE_EXECUTABLE";
const MODELS_DIR_ENV: &str = "SIKEMUX_VOICE_MODELS_DIR";
const MIN_AUDIO_MS: u64 = 300;
const MACOS_DEFAULT_APP_ID: &str = "com.nodelike.sikemux";

const MODEL_FETCH_VARIABLES: [&str; 5] = [
    "REGISTRY_URL",
    "MODEL_REGISTRY_URL",
    "HF_TOKEN",
    "HUGGING_FACE_HUB_TOKEN",
    "HUGGINGFACEHUB_API_TOKEN",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ParakeetInstall {
    pub executable: PathBuf,
    pub models_dir: PathBuf,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
enum HelperCommand<'a> {
    #[serde(rename_all = "camelCase")]
    Prepare {
        models_dir: &'a Path,
    },
    TranscribeFile {
        path: &'a Path,
    },
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
enum HelperEvent {
    Progress {},
    Ready,
    Transcript {
        text: String,
    },
    Error {
        reason: String,
        message: String,
    },
    #[serde(other)]
    Other,
}

struct WarmHelper {
    install: ParakeetInstall,
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl Drop for WarmHelper {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct RunnerState {
    warm: Option<WarmHelper>,
    supports_transcribe_file: bool,
}

impl Default for RunnerState {
    fn default() -> Self {
        Self {
            warm: None,
            supports_transcribe_file: true,
        }
    }
}

/// Serializes host-local Parakeet transcription requests across a cached helper process.
#[derive(Default)]
pub(crate) struct LocalParakeetRunner {
    state: Mutex<RunnerState>,
}

impl LocalParakeetRunner {
    pub(crate) fn transcribe_audio_bytes(
        &self,
        data_dir: Option<&Path>,
        audio_bytes: &[u8],
        sample_rate_hz: u32,
        channels: u8,
        encoding: VoiceAudioEncoding,
    ) -> Result<String, String> {
        if audio_bytes.is_empty() {
            return Ok(String::new());
        }
        let (file_bytes, suffix) = match encoding {
            VoiceAudioEncoding::Pcm16le => {
                if pcm16_duration_ms(audio_bytes.len(), sample_rate_hz, channels) < MIN_AUDIO_MS {
                    return Ok(String::new());
                }
                (
                    wrap_pcm16le_as_wav(audio_bytes, sample_rate_hz, channels),
                    ".wav",
                )
            }
            VoiceAudioEncoding::Wav => {
                let payload = audio_bytes.len().saturating_sub(44);
                if pcm16_duration_ms(payload, sample_rate_hz, channels) < MIN_AUDIO_MS {
                    return Ok(String::new());
                }
                (audio_bytes.to_vec(), ".wav")
            }
            VoiceAudioEncoding::Opus => (audio_bytes.to_vec(), ".ogg"),
            VoiceAudioEncoding::Webm => (audio_bytes.to_vec(), ".webm"),
        };

        let install = resolve_installation(data_dir)?;
        let mut temp = tempfile::Builder::new()
            .prefix("sikemux-dictation-")
            .suffix(suffix)
            .tempfile()
            .map_err(|err| format!("failed to stage dictation audio: {err}"))?;
        temp.write_all(&file_bytes)
            .and_then(|()| temp.flush())
            .map_err(|err| format!("failed to write staged dictation audio: {err}"))?;

        self.transcribe_file(&install, temp.path())
    }

    fn transcribe_file(
        &self,
        install: &ParakeetInstall,
        audio_path: &Path,
    ) -> Result<String, String> {
        let mut state = self.state.locked();
        if state.supports_transcribe_file {
            match transcribe_via_warm(&mut state, install, audio_path) {
                Ok(text) => return Ok(text),
                Err(WarmError::UnsupportedCommand) => {
                    state.warm = None;
                    state.supports_transcribe_file = false;
                }
                Err(WarmError::Failed(err)) => return Err(err),
            }
        }
        transcribe_oneshot(install, audio_path)
    }
}

enum WarmError {
    UnsupportedCommand,
    Failed(String),
}

fn transcribe_via_warm(
    state: &mut RunnerState,
    install: &ParakeetInstall,
    audio_path: &Path,
) -> Result<String, WarmError> {
    for attempt in 0..2 {
        let needs_spawn = match state.warm.as_mut() {
            Some(warm) => warm.install != *install || !matches!(warm.child.try_wait(), Ok(None)),
            None => true,
        };
        if needs_spawn {
            state.warm = None;
            let spawned = spawn_and_prepare(install).map_err(WarmError::Failed)?;
            state.warm = Some(spawned);
        }
        let Some(warm) = state.warm.as_mut() else {
            return Err(WarmError::Failed(
                "local Parakeet helper did not start".to_owned(),
            ));
        };
        match request_transcribe_file(warm, audio_path) {
            Ok(text) => return Ok(text),
            Err(TranscribeCallError::UnsupportedCommand) => {
                return Err(WarmError::UnsupportedCommand);
            }
            Err(TranscribeCallError::BrokenPipe(err)) if attempt == 0 => {
                state.warm = None;
                let _ = err;
            }
            Err(TranscribeCallError::BrokenPipe(err) | TranscribeCallError::HelperError(err)) => {
                state.warm = None;
                return Err(WarmError::Failed(err));
            }
        }
    }
    Err(WarmError::Failed(
        "local Parakeet helper stopped responding".to_owned(),
    ))
}

enum TranscribeCallError {
    UnsupportedCommand,
    BrokenPipe(String),
    HelperError(String),
}

fn spawn_and_prepare(install: &ParakeetInstall) -> Result<WarmHelper, String> {
    let mut cmd = helper_command(&install.executable);
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| format!("failed to launch local Parakeet helper: {err}"))?;
    let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        let _ = child.kill();
        let _ = child.wait();
        return Err("local Parakeet helper started without stdio pipes".to_owned());
    };
    let mut reader = BufReader::new(stdout);
    write_command(
        &mut stdin,
        &HelperCommand::Prepare {
            models_dir: &install.models_dir,
        },
    )?;

    let mut line = String::new();
    loop {
        line.clear();
        let read = reader
            .read_line(&mut line)
            .map_err(|err| format!("failed reading Parakeet helper output: {err}"))?;
        if read == 0 {
            let _ = child.kill();
            let _ = child.wait();
            return Err("local Parakeet helper exited while loading speech models".to_owned());
        }
        let Ok(event) = sikemux_base::json::from_str::<HelperEvent>(line.trim()) else {
            continue;
        };
        match event {
            HelperEvent::Ready => {
                return Ok(WarmHelper {
                    install: install.clone(),
                    child,
                    stdin,
                    stdout: reader,
                });
            }
            HelperEvent::Error { message, .. } => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("local Parakeet failed to load models: {message}"));
            }
            HelperEvent::Progress {} | HelperEvent::Transcript { .. } | HelperEvent::Other => {}
        }
    }
}

fn request_transcribe_file(
    warm: &mut WarmHelper,
    audio_path: &Path,
) -> Result<String, TranscribeCallError> {
    write_command(
        &mut warm.stdin,
        &HelperCommand::TranscribeFile { path: audio_path },
    )
    .map_err(TranscribeCallError::BrokenPipe)?;

    let mut line = String::new();
    loop {
        line.clear();
        let read = warm
            .stdout
            .read_line(&mut line)
            .map_err(|err| TranscribeCallError::BrokenPipe(err.to_string()))?;
        if read == 0 {
            return Err(TranscribeCallError::BrokenPipe(
                "local Parakeet helper closed stdout before returning a transcript".to_owned(),
            ));
        }
        let Ok(event) = sikemux_base::json::from_str::<HelperEvent>(line.trim()) else {
            continue;
        };
        match event {
            HelperEvent::Transcript { text } => return Ok(text.trim().to_owned()),
            HelperEvent::Error { reason, message } => {
                if reason == "protocol" {
                    return Err(TranscribeCallError::UnsupportedCommand);
                }
                return Err(TranscribeCallError::HelperError(format!(
                    "local Parakeet transcription failed: {message}"
                )));
            }
            HelperEvent::Progress {} | HelperEvent::Ready | HelperEvent::Other => {}
        }
    }
}

fn transcribe_oneshot(install: &ParakeetInstall, audio_path: &Path) -> Result<String, String> {
    let output = helper_command(&install.executable)
        .arg("--transcribe")
        .arg(audio_path)
        .arg("--models")
        .arg(&install.models_dir)
        .stdin(Stdio::null())
        .output()
        .map_err(|err| format!("failed to run local Parakeet helper: {err}"))?;

    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut transcript: Option<String> = None;
    let mut helper_error: Option<String> = None;
    for line in stdout.lines() {
        let Ok(event) = sikemux_base::json::from_str::<HelperEvent>(line.trim()) else {
            continue;
        };
        match event {
            HelperEvent::Transcript { text } => transcript = Some(text.trim().to_owned()),
            HelperEvent::Error { message, .. } => helper_error = Some(message),
            HelperEvent::Progress {} | HelperEvent::Ready | HelperEvent::Other => {}
        }
    }

    if let Some(text) = transcript {
        return Ok(text);
    }
    if let Some(message) = helper_error {
        return Err(format!("local Parakeet transcription failed: {message}"));
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    if !output.status.success() {
        if stderr.is_empty() {
            return Err(format!(
                "local Parakeet helper exited with status {}",
                output.status
            ));
        }
        return Err(format!("local Parakeet helper failed: {stderr}"));
    }
    Err("local Parakeet helper returned no transcript".to_owned())
}

fn helper_command(executable: &Path) -> Command {
    let mut cmd = sikemux_process::user_environment::command(executable);
    for variable in MODEL_FETCH_VARIABLES {
        cmd.env_remove(variable);
    }
    cmd
}

fn write_command(stdin: &mut ChildStdin, command: &HelperCommand<'_>) -> Result<(), String> {
    let mut line = serde_json::to_string(command).map_err(|err| err.to_string())?;
    line.push('\n');
    stdin
        .write_all(line.as_bytes())
        .and_then(|()| stdin.flush())
        .map_err(|err| format!("local Parakeet helper pipe closed: {err}"))
}

pub(crate) fn is_installed(data_dir: Option<&Path>) -> bool {
    resolve_installation(data_dir).is_ok()
}

pub(crate) fn resolve_installation(data_dir: Option<&Path>) -> Result<ParakeetInstall, String> {
    let explicit_helper = std::env::var_os(HELPER_ENV).filter(|v| !v.is_empty());
    if !cfg!(target_os = "macos") && explicit_helper.is_none() {
        return Err(
            "Local Parakeet dictation is only available on macOS hosts. Configure an ElevenLabs, Deepgram, or Managed Edge key in voice settings."
                .to_owned(),
        );
    }

    let models_dir = candidate_models_dirs(data_dir)
        .into_iter()
        .find(|dir| has_asr_models(dir))
        .ok_or_else(|| {
            "Local Parakeet speech models are not installed on this host. Enable dictation in the Mac app to download them, or add an ElevenLabs/Deepgram key in voice settings."
                .to_owned()
        })?;

    let executable = resolve_executable(&models_dir).ok_or_else(|| {
        "Local Parakeet voice helper is missing on this host. Reinstall Sikemux on Mac or add an ElevenLabs/Deepgram key in voice settings."
            .to_owned()
    })?;

    Ok(ParakeetInstall {
        executable,
        models_dir,
    })
}

fn has_asr_models(models_dir: &Path) -> bool {
    models_dir.join(ASR_FOLDER).join(ASR_SENTINEL).exists()
}

fn candidate_models_dirs(data_dir: Option<&Path>) -> Vec<PathBuf> {
    if let Some(env_dir) = std::env::var_os(MODELS_DIR_ENV).filter(|v| !v.is_empty()) {
        return vec![PathBuf::from(env_dir)];
    }
    let mut candidates = Vec::new();
    if let Some(dir) = data_dir {
        candidates.push(dir.join("voice"));
    }
    if let Some(app_data) = sikemux_process::paths::data_dir() {
        let voice_dir = app_data.join("voice");
        if !candidates.contains(&voice_dir) {
            candidates.push(voice_dir);
        }
    }
    if cfg!(target_os = "macos") {
        if let Some(home) = sikemux_process::paths::home() {
            let prod_voice = home
                .join("Library/Application Support")
                .join(MACOS_DEFAULT_APP_ID)
                .join("voice");
            if !candidates.contains(&prod_voice) {
                candidates.push(prod_voice);
            }
        }
    }
    candidates
}

fn resolve_executable(models_dir: &Path) -> Option<PathBuf> {
    if let Some(env_path) = std::env::var_os(HELPER_ENV) {
        if env_path.is_empty() {
            return None;
        }
        let path = PathBuf::from(env_path);
        return path.is_file().then_some(path);
    }

    if let Some(local) = sikemux_base::download::local_helper(HELPER_ENV, HELPER_NAME) {
        return Some(local);
    }

    if let Ok(exe) = std::env::current_exe() {
        if let Some(bundle) = sikemux_process::paths::app_bundle_of_core(&exe) {
            for rel in ["Contents/Helpers", "Contents/MacOS"] {
                let bundled = bundle.join(rel).join(HELPER_NAME);
                if bundled.is_file() {
                    return Some(bundled);
                }
            }
        }
    }

    let in_models = models_dir.join(HELPER_NAME);
    if in_models.is_file() {
        return Some(in_models);
    }

    if cfg!(target_os = "macos") {
        if let Some(home) = sikemux_process::paths::home() {
            let prod_helper = home
                .join("Library/Application Support")
                .join(MACOS_DEFAULT_APP_ID)
                .join("voice")
                .join(HELPER_NAME);
            if prod_helper.is_file() {
                return Some(prod_helper);
            }
        }
    }

    None
}

fn pcm16_duration_ms(byte_len: usize, sample_rate_hz: u32, channels: u8) -> u64 {
    let bytes_per_sec = u64::from(sample_rate_hz.max(1)) * u64::from(channels.max(1)) * 2;
    (byte_len as u64).saturating_mul(1_000) / bytes_per_sec.max(1)
}
