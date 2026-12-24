package com.nodelike.sikemux.voice

import android.content.Context
import androidx.compose.runtime.Stable
import com.nodelike.sikemux.core.DeviceAccess
import com.nodelike.sikemux.core.Hub
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import uniffi.sikemux_mobile.ConnectionInterface

@Stable
@Suppress("TooManyFunctions")
class VoiceStore(
    context: Context,
    private val hub: Hub,
    private val scope: CoroutineScope,
    private val ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
) {
    private val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
    private val capture: VoiceCaptureHandle = VoiceAudioCapture(scope, ioDispatcher)
    private val mutableState = MutableStateFlow(VoiceUiState(config = VoiceWire.loadConfig(prefs)))
    val state: StateFlow<VoiceUiState> = mutableStateFlow()

    private var timerJob: Job? = null
    private var dictationCallback: ((String, Boolean) -> Unit)? = null
    private var dictationUploader: VoiceDictationUploader? = null
    private var dictationAttempt = 0L

    private fun mutableStateFlow(): StateFlow<VoiceUiState> = mutableState.asStateFlow()

    fun openSettings() {
        mutableState.update { it.copy(settingsOpen = true) }
        hub.openConnections().firstOrNull()?.second?.let(::syncFrom)
    }

    fun closeSettings() = mutableState.update { it.copy(settingsOpen = false) }

    fun clearNotice() = mutableState.update { it.copy(notice = null) }

    fun syncFrom(connection: ConnectionInterface) {
        scope.launch {
            val result = withContext(ioDispatcher) { runCatching { connection.call("voiceConfigGet", "{}") } }
            result.onSuccess { raw ->
                VoiceWire.parseConfig(raw, mutableState.value.config)?.let { remote ->
                    VoiceWire.saveConfig(prefs, remote)
                    mutableState.update {
                        it.copy(config = remote.copy(coreSynced = true), coreVoiceSupported = true)
                    }
                }
            }.onFailure { err ->
                if (VoiceWire.isUnsupportedRpc(err)) {
                    mutableState.update { it.copy(coreVoiceSupported = false) }
                }
            }
        }
    }

    fun updateConfig(transform: (VoiceConfig) -> VoiceConfig) {
        val next = transform(mutableState.value.config)
        VoiceWire.saveConfig(prefs, next)
        mutableState.update {
            it.copy(config = next, call = it.call.copy(captionsVisible = next.liveCaptions))
        }
        val params = VoiceWire.encodeConfig(next)
        hub.openConnections()
            .filter { (core, conn) -> conn.isOpen() && hub.device(core)?.access != DeviceAccess.WATCH }
            .forEach { (_, conn) ->
                scope.launch(ioDispatcher) { runCatching { conn.call("voiceConfigSet", params) } }
            }
    }

    fun startDictation(
        core: String,
        agentId: String,
        onFinished: (text: String, sendImmediately: Boolean) -> Unit,
    ) {
        if (mutableState.value.call.active) endCall()
        if (mutableState.value.dictation.active) return
        val conn = openWritableConnection(core)
        if (conn == null) {
            showNotice("Host is offline. Reconnect to use voice dictation.")
            return
        }
        val attempt = ++dictationAttempt
        dictationCallback = onFinished
        mutableState.update {
            it.copy(
                notice = null,
                dictation =
                    DictationSession(
                        DictationPhase.LISTENING,
                        core,
                        agentId,
                        levels = List(WAVE_BAR_COUNT) { IDLE_LEVEL },
                    ),
            )
        }
        scope.launch {
            val params =
                VoiceWire.encodeDictationStart(agentId, mutableState.value.config.cleanupDictation, SAMPLE_RATE_HZ)
            val startRes = withContext(ioDispatcher) { runCatching { conn.call("voiceDictationStart", params) } }
            val sessionId =
                startRes.fold(
                    onSuccess = { raw -> VoiceWire.extractString(raw, "sessionId", "id") },
                    onFailure = { err ->
                        handleRpcFailure(err, "Could not start voice dictation on this host.")
                        cancelDictation()
                        return@launch
                    },
                )
            if (sessionId == null) {
                showNotice("Host returned an invalid dictation session.")
                cancelDictation()
                return@launch
            }
            if (dictationAttempt != attempt || mutableState.value.dictation.phase != DictationPhase.LISTENING) {
                stopDictationRemote(conn, sessionId, cancel = true)
                return@launch
            }
            val uploader =
                VoiceDictationUploader(
                    scope = scope,
                    ioDispatcher = ioDispatcher,
                    sessionId = sessionId,
                    sendChunk = { payload -> conn.call("voiceDictationAudio", payload) },
                    onPartial = { partial -> updateDictationTranscript(sessionId, partial) },
                )
            dictationUploader = uploader
            mutableState.update { it.copy(dictation = it.dictation.copy(sessionId = sessionId)) }
            startTimer(::tickDictation)
            val started =
                capture.start(
                    preferVoiceRecognition = true,
                    onLevel = ::pushDictationLevel,
                    onChunk = uploader::enqueue,
                    onError = { msg -> failDictation(msg) },
                )
            if (!started) cancelDictation()
        }
    }

    fun stopDictation(sendImmediately: Boolean) {
        val current = mutableState.value.dictation
        if (!current.active || current.phase == DictationPhase.CLEANING) return
        val captureStopJob = capture.stop(flushPending = true)
        stopTimer()
        mutableState.update { it.copy(dictation = it.dictation.copy(phase = DictationPhase.CLEANING)) }
        val core = current.core
        val sessionId = current.sessionId
        val polish = mutableState.value.config.cleanupDictation
        val callback = dictationCallback
        val uploader = dictationUploader
        dictationCallback = null
        dictationUploader = null
        scope.launch {
            withTimeoutOrNull(STOP_FLUSH_TIMEOUT_MS) { captureStopJob?.join() }
            val uploadError = uploader?.flushAndClose()
            val conn = core?.let(::openWritableConnection)
            val stopResult =
                if (conn != null && sessionId != null) {
                    val params = VoiceWire.encodeDictationStop(sessionId, cancel = false, polish = polish)
                    withContext(ioDispatcher) { runCatching { conn.call("voiceDictationStop", params) } }
                } else {
                    null
                }
            mutableState.update { it.copy(dictation = DictationSession()) }
            when (val outcome = resolveDictationStop(stopResult, uploadError)) {
                is DictationStopOutcome.Transcript -> callback?.invoke(outcome.text, sendImmediately)
                is DictationStopOutcome.Notice -> {
                    if (outcome.unsupportedRpc) mutableState.update { it.copy(coreVoiceSupported = false) }
                    showNotice(outcome.message)
                }
            }
        }
    }

    fun cancelDictation() {
        dictationAttempt += 1L
        val current = mutableState.value.dictation
        capture.stop(flushPending = false)
        stopTimer()
        dictationUploader?.cancel()
        dictationUploader = null
        dictationCallback = null
        mutableState.update { it.copy(dictation = DictationSession()) }
        val conn = current.core?.let(::openWritableConnection) ?: return
        val sessionId = current.sessionId ?: return
        stopDictationRemote(conn, sessionId, cancel = true)
    }

    fun startCall(
        core: String,
        agentId: String,
        agentLabel: String,
        hostName: String,
    ) {
        if (mutableState.value.dictation.active) cancelDictation()
        val existing = mutableState.value.call
        if (existing.active && existing.core == core && existing.agentId == agentId) {
            mutableState.update { it.copy(call = it.call.copy(minimized = false)) }
            return
        }
        if (existing.active) endCall()
        val conn = openWritableConnection(core)
        if (conn == null) {
            showNotice("Host is offline. Reconnect to start a live voice call.")
            return
        }
        val label = if (agentLabel.startsWith("@")) agentLabel else "@$agentLabel"
        mutableState.update {
            it.copy(
                notice = null,
                call =
                    VoiceCallSession(
                        phase = VoiceCallPhase.CONNECTING,
                        core = core,
                        agentId = agentId,
                        agentLabel = label,
                        hostName = hostName,
                        captionsVisible = it.config.liveCaptions,
                    ),
            )
        }
        scope.launch {
            val params = VoiceWire.encodeCallStart(agentId, label, SAMPLE_RATE_HZ)
            val startRes = withContext(ioDispatcher) { runCatching { conn.call("voiceDuetStart", params) } }
            val sessionId =
                startRes.fold(
                    onSuccess = { raw -> VoiceWire.extractString(raw, "sessionId", "id") ?: "live-call" },
                    onFailure = { err ->
                        handleRpcFailure(err, "Live voice calls require an updated host core.")
                        endCall()
                        return@launch
                    },
                )
            mutableState.update {
                it.copy(call = it.call.copy(phase = VoiceCallPhase.LISTENING, sessionId = sessionId))
            }
            startTimer(::tickCall)
            val started =
                capture.start(
                    preferVoiceRecognition = false,
                    onLevel = ::onCallLevel,
                    onChunk = { chunk -> onCallLevel(chunk.rms) },
                    onError = { msg -> failCall(msg) },
                )
            if (!started) endCall()
        }
    }

    fun toggleMute() {
        var updatedCall: VoiceCallSession? = null
        mutableState.update { state ->
            if (!state.call.active) return@update state
            state.withMutedToggled().also { updatedCall = it.call }
        }
        val active = updatedCall ?: return
        val conn = active.core?.let(::openWritableConnection) ?: return
        val sessionId = active.sessionId ?: return
        val payload = VoiceWire.encodeCallUpdate(sessionId, active.phase, active.muted)
        scope.launch(ioDispatcher) { runCatching { conn.call("voiceDuetUpdate", payload) } }
    }

    fun toggleCaptions() {
        mutableState.update { state ->
            state.copy(call = state.call.copy(captionsVisible = !state.call.captionsVisible))
        }
    }

    fun setMinimized(minimized: Boolean) {
        mutableState.update { state ->
            if (!state.call.active) state else state.copy(call = state.call.copy(minimized = minimized))
        }
    }

    fun interruptCall() {
        val current = mutableState.value.call
        if (!current.active || current.muted) return
        mutableState.update { it.copy(call = it.call.copy(phase = VoiceCallPhase.BARGE_IN, thinkingStatus = null)) }
        val conn = current.core?.let(::openWritableConnection) ?: return
        val sessionId = current.sessionId ?: return
        scope.launch(ioDispatcher) {
            runCatching { conn.call("voiceDuetUpdate", VoiceWire.encodeCallInterrupt(sessionId)) }
        }
    }

    fun endCall() {
        val current = mutableState.value.call
        capture.stop(flushPending = false)
        stopTimer()
        mutableState.update { it.copy(call = VoiceCallSession()) }
        val conn = current.core?.let(::openWritableConnection) ?: return
        val sessionId = current.sessionId ?: return
        scope.launch(ioDispatcher) {
            runCatching { conn.call("voiceDuetStop", VoiceWire.encodeSessionOnly(sessionId)) }
        }
    }

    private fun stopDictationRemote(
        conn: ConnectionInterface,
        sessionId: String,
        cancel: Boolean,
    ) {
        scope.launch(ioDispatcher) {
            runCatching { conn.call("voiceDictationStop", VoiceWire.encodeDictationStop(sessionId, cancel)) }
        }
    }

    private fun pushDictationLevel(level: Float) {
        scope.launch { mutableState.update { it.withDictationLevel(level, WAVE_BAR_COUNT) } }
    }

    private fun updateDictationTranscript(
        sessionId: String,
        partial: String,
    ) {
        scope.launch { mutableState.update { it.withDictationPartial(sessionId, partial) } }
    }

    private fun onCallLevel(level: Float) {
        scope.launch { mutableState.update { it.withCallLevel(level) } }
    }

    private fun failDictation(msg: String) {
        scope.launch {
            showNotice(msg)
            cancelDictation()
        }
    }

    private fun failCall(msg: String) {
        scope.launch {
            showNotice(msg)
            endCall()
        }
    }

    private fun startTimer(onTick: () -> Unit) {
        stopTimer()
        timerJob =
            scope.launch {
                while (isActive) {
                    delay(TICK_MS)
                    onTick()
                }
            }
    }

    private fun stopTimer() {
        timerJob?.cancel()
        timerJob = null
    }

    private fun tickDictation() = mutableState.update(VoiceUiState::withDictationTick)

    private fun tickCall() = mutableState.update(VoiceUiState::withCallTick)

    private fun openWritableConnection(core: String): ConnectionInterface? {
        if (hub.device(core)?.access == DeviceAccess.WATCH) return null
        return hub.openConnections().firstOrNull { it.first == core }?.second?.takeIf { it.isOpen() }
    }

    private fun handleRpcFailure(
        err: Throwable,
        fallback: String,
    ) {
        if (VoiceWire.isUnsupportedRpc(err)) {
            mutableState.update { it.copy(coreVoiceSupported = false) }
        }
        showNotice(VoiceWire.formatRpcError(err, fallback))
    }

    private fun showNotice(message: String) = mutableState.update { it.copy(notice = VoiceNotice(message)) }

    private companion object {
        const val PREFS_NAME = "sikemux-voice-config"
        const val SAMPLE_RATE_HZ = 16_000
        const val WAVE_BAR_COUNT = 22
        const val IDLE_LEVEL = 0.08f
        const val TICK_MS = 1_000L
        const val STOP_FLUSH_TIMEOUT_MS = 350L
    }
}
