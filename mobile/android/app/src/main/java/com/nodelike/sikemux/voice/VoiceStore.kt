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
import kotlinx.coroutines.withTimeoutOrNull
import uniffi.sikemux_mobile.ConnectionInterface

@Stable
@Suppress("TooManyFunctions")
class VoiceStore internal constructor(
    private val prefs: SharedPreferences,
    private val openConnections: () -> List<Pair<String, ConnectionInterface>>,
    private val deviceAccess: (String) -> DeviceAccess?,
    private val scope: CoroutineScope,
    private val ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
    private val capture: VoiceCaptureHandle = VoiceAudioCapture(scope, ioDispatcher),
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
    )

    private val mutableState = MutableStateFlow(VoiceUiState(config = VoiceWire.loadConfig(prefs)))
    val state: StateFlow<VoiceUiState> = mutableState.asStateFlow()

    private var timerJob: Job? = null
    private var dictationCallback: ((String, Boolean) -> Unit)? = null
    private var dictationUploader: VoiceDictationUploader? = null
    private var dictationAttempt = 0L
    private var nextDictation: (() -> Unit)? = null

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

    /** Listens for `target`. Words another composer is still hearing are first kept in that composer's draft. */
    fun startDictation(
        target: DictationTarget,
        onFinished: (text: String, sendImmediately: Boolean) -> Unit,
    ) {
        if (mutableState.value.call.active) endCall()
        val current = mutableState.value.dictation
        if (current.active) {
            if (current.target?.sameComposer(target) == true) return
            nextDictation = { startDictation(target, onFinished) }
            stopDictation(sendImmediately = false)
            return
        }
        val core = target.core
        val conn =
            lookupWritableConnection(core).openOrNotify(
                core = core,
                action = "dictation",
                offlineNotice = "Host is offline. Reconnect to use voice dictation.",
                watchOnlyNotice = WATCH_ONLY_DICTATION_NOTICE,
                onNotice = { showNotice(it, target) },
            ) ?: return
        val attempt = ++dictationAttempt
        dictationCallback = onFinished
        val quiet = List(WAVE_BAR_COUNT) { IDLE_LEVEL }
        val listening = DictationSession(DictationPhase.LISTENING, target = target, levels = quiet)
        mutableState.update { it.copy(notice = null, dictation = listening) }
        scope.launch {
            val params =
                VoiceWire.encodeDictationStart(target, mutableState.value.config.cleanupDictation, SAMPLE_RATE_HZ)
            val startRes = withContext(ioDispatcher) { runCatching { conn.call("voiceDictationStart", params) } }
            val sessionId =
                startRes.fold(
                    onSuccess = { raw -> VoiceWire.extractString(raw, "sessionId", "id") },
                    onFailure = { err ->
                        logVoiceWarning("voiceDictationStart failed (target=$target)", err)
                        handleRpcFailure(err, "Could not start voice dictation on this host.", target)
                        cancelDictation()
                        return@launch
                    },
                )
            if (sessionId == null) {
                logVoiceWarning("voiceDictationStart returned missing sessionId (target=$target)")
                showNotice("Host returned an invalid dictation session.", target)
                cancelDictation()
                return@launch
            }
            if (dictationAttempt != attempt || mutableState.value.dictation.phase != DictationPhase.LISTENING) {
                discardRemote(conn, sessionId)
                return@launch
            }
            val uploader =
                VoiceDictationUploader(
                    scope = scope,
                    ioDispatcher = ioDispatcher,
                    sessionId = sessionId,
                    sendChunk = { payload -> conn.call("voiceDictationAudio", payload) },
                    onPartial = { partial ->
                        scope.launch { mutableState.update { it.withDictationPartial(sessionId, partial) } }
                    },
                )
            dictationUploader = uploader
            mutableState.update { it.copy(dictation = it.dictation.copy(sessionId = sessionId)) }
            startTimer { mutableState.update(VoiceUiState::withDictationTick) }
            val started =
                capture.start(
                    preferVoiceRecognition = true,
                    onLevel = { level ->
                        scope.launch { mutableState.update { it.withDictationLevel(level, WAVE_BAR_COUNT) } }
                    },
                    onChunk = uploader::enqueue,
                    onError = { msg ->
                        scope.launch {
                            showNotice(msg, target)
                            cancelDictation()
                        }
                    },
                )
            if (!started) cancelDictation()
        }
    }

    fun stopDictation(sendImmediately: Boolean) {
        val current = mutableState.value.dictation
        if (!current.active || current.phase == DictationPhase.CLEANING) return
        val attempt = dictationAttempt
        val captureStopJob = capture.stop(flushPending = true)
        stopTimer()
        mutableState.update { it.copy(dictation = it.dictation.copy(phase = DictationPhase.CLEANING)) }
        val core = current.target?.core
        val sessionId = current.sessionId
        val polish = mutableState.value.config.cleanupDictation
        val callback = dictationCallback
        val uploader = dictationUploader
        dictationCallback = null
        dictationUploader = null
        scope.launch {
            withTimeoutOrNull(STOP_FLUSH_TIMEOUT_MS) { captureStopJob?.join() }
            val uploadError = uploader?.flushAndClose()
            if (dictationAttempt != attempt) return@launch
            val stopInput = requestDictationStop(core, sessionId, polish, ioDispatcher, ::lookupWritableConnection)
            if (dictationAttempt != attempt) return@launch
            mutableState.update { it.copy(dictation = DictationSession()) }
            when (val outcome = resolveDictationStop(stopInput, uploadError)) {
                is DictationStopOutcome.Transcript -> callback?.invoke(outcome.text, sendImmediately)
                is DictationStopOutcome.Notice -> {
                    if (outcome.unsupportedRpc) mutableState.update { it.copy(coreVoiceSupported = false) }
                    showNotice(outcome.message, current.target)
                }
            }
            nextDictation?.also { nextDictation = null }?.invoke()
        }
    }

    fun cancelDictation() {
        dictationAttempt += 1L
        nextDictation = null
        val current = mutableState.value.dictation
        capture.stop(flushPending = false)
        stopTimer()
        dictationUploader?.cancel()
        dictationUploader = null
        dictationCallback = null
        mutableState.update { it.copy(dictation = DictationSession()) }
        val sessionId = current.sessionId ?: return
        val core = current.target?.core ?: return
        val conn =
            openWritableConnection(core)
                ?: return logVoiceWarning("Dictation not discarded on the host, it is away (sessionId=$sessionId)")
        discardRemote(conn, sessionId)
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

    private fun discardRemote(
        conn: ConnectionInterface,
        sessionId: String,
    ) {
        scope.launch(ioDispatcher) {
            runCatching { conn.call("voiceDictationStop", VoiceWire.encodeDictationStop(sessionId, true)) }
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
        const val SAMPLE_RATE_HZ = 16_000
        const val WAVE_BAR_COUNT = 22
        const val IDLE_LEVEL = 0.08f
        const val TICK_MS = 1_000L
        const val STOP_FLUSH_TIMEOUT_MS = 350L
    }
}
