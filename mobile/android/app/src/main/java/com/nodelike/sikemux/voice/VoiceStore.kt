package com.nodelike.sikemux.voice

import android.content.Context
import android.content.SharedPreferences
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
import uniffi.sikemux_mobile.ConnectionInterface

@Stable
class VoiceStore internal constructor(
    private val prefs: SharedPreferences,
    private val openConnections: () -> List<Pair<String, ConnectionInterface>>,
    private val deviceAccess: (String) -> DeviceAccess?,
    private val scope: CoroutineScope,
    private val ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
    private val capture: VoiceCaptureHandle = VoiceAudioCapture(scope, ioDispatcher),
    watchHost: (String) -> (() -> Unit)? = { null },
    awaitHostConnection: suspend (String, Long) -> ConnectionInterface? = { _, _ -> null },
) {
    constructor(
        context: Context,
        hub: Hub,
        scope: CoroutineScope,
        ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
    ) : this(
        prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE),
        openConnections = hub::openConnections,
        deviceAccess = { core -> hub.device(core)?.access },
        scope = scope,
        ioDispatcher = ioDispatcher,
        watchHost = { core -> startHubHostWatch(hub, core) },
        awaitHostConnection = { core, timeoutMs -> awaitHubHostConnection(hub, core, timeoutMs) },
    )

    private val mutableState = MutableStateFlow(VoiceUiState(config = VoiceWire.loadConfig(prefs)))
    val state: StateFlow<VoiceUiState> = mutableState.asStateFlow()

    private var timerJob: Job? = null

    private val dictationRunner =
        VoiceDictationRunner(
            mutableState = mutableState,
            scope = scope,
            ioDispatcher = ioDispatcher,
            capture = capture,
            host =
                DictationHostBridge(
                    deviceAccess = deviceAccess,
                    lookupWritableConnection = ::lookupWritableConnection,
                    watchHost = watchHost,
                    awaitHostConnection = awaitHostConnection,
                ),
            startTimer = ::startTimer,
            stopTimer = ::stopTimer,
            endActiveCall = ::endCall,
            showNotice = ::showNotice,
            handleRpcFailure = ::handleRpcFailure,
        )

    fun openSettings() {
        mutableState.update { it.copy(settingsOpen = true) }
        openConnections().firstOrNull()?.second?.let(::syncFrom)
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
        openConnections()
            .filter { (core, conn) -> conn.isOpen() && deviceAccess(core) != DeviceAccess.WATCH }
            .forEach { (_, conn) ->
                scope.launch(ioDispatcher) { runCatching { conn.call("voiceConfigSet", params) } }
            }
    }

    /** Convenience entry point for quick dictation (PR 2): never auto-sends transcripts. */
    fun startQuickDictation(
        target: DictationTarget,
        onTranscript: (String) -> Unit,
    ) = dictationRunner.start(target) { text, _ -> onTranscript(text) }

    /** Sends what is being heard to another chat without stopping the microphone. */
    fun retargetDictation(target: DictationTarget) = dictationRunner.retarget(target)

    /**
     * Listens immediately (`<150 ms`) into a bounded local PCM16LE ring buffer while connecting
     * to the host in parallel. Words another composer is still hearing are first kept in its draft.
     */
    fun startDictation(
        target: DictationTarget,
        onFinished: (text: String, sendImmediately: Boolean) -> Unit,
    ) = dictationRunner.start(target, onFinished)

    fun stopDictation(sendImmediately: Boolean) = dictationRunner.stop(sendImmediately)

    fun retryPendingDictation(onFinished: ((String, Boolean) -> Unit)? = null) =
        dictationRunner.retryPending(onFinished)

    fun discardPendingDictation() = dictationRunner.discardPending()

    fun cancelDictation() = dictationRunner.cancel()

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
        val conn =
            lookupWritableConnection(core).openOrNotify(
                core = core,
                action = "call",
                offlineNotice = "Host is offline. Reconnect to start a live voice call.",
                watchOnlyNotice = WATCH_ONLY_CALL_NOTICE,
                onNotice = { showNotice(it) },
            ) ?: return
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
            val params = VoiceWire.encodeCallStart(agentId, label, VOICE_SAMPLE_RATE_HZ)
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
            startTimer { mutableState.update(VoiceUiState::withCallTick) }
            val started =
                capture.start(
                    preferVoiceRecognition = false,
                    onLevel = { level -> scope.launch { mutableState.update { it.withCallLevel(level) } } },
                    onChunk = { chunk -> scope.launch { mutableState.update { it.withCallLevel(chunk.rms) } } },
                    onError = { msg ->
                        scope.launch {
                            showNotice(msg)
                            endCall()
                        }
                    },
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

    fun toggleCaptions() =
        mutableState.update { state ->
            state.copy(call = state.call.copy(captionsVisible = !state.call.captionsVisible))
        }

    fun setMinimized(minimized: Boolean) =
        mutableState.update { state ->
            if (!state.call.active) state else state.copy(call = state.call.copy(minimized = minimized))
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

    private fun lookupWritableConnection(core: String): WritableConnectionLookup =
        lookupWritableVoiceConnection(core, openConnections, deviceAccess)

    private fun openWritableConnection(core: String): ConnectionInterface? =
        (lookupWritableConnection(core) as? WritableConnectionLookup.Open)?.connection

    private fun handleRpcFailure(
        err: Throwable,
        fallback: String,
        target: DictationTarget? = null,
    ) {
        if (VoiceWire.isUnsupportedRpc(err)) {
            mutableState.update { it.copy(coreVoiceSupported = false) }
        }
        showNotice(VoiceWire.formatRpcError(err, fallback), target)
    }

    private fun showNotice(
        message: String,
        target: DictationTarget? = null,
    ) = mutableState.update { it.copy(notice = VoiceNotice(message, target = target)) }

    private companion object {
        const val PREFS_NAME = "sikemux-voice-config"
        const val TICK_MS = 1_000L
    }
}
