package com.nodelike.sikemux.voice

import com.nodelike.sikemux.core.DeviceAccess
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import uniffi.sikemux_mobile.ConnectionInterface

/**
 * Owns the Android dictation session lifecycle: `<150 ms` instant capture into a bounded local
 * PCM16LE ring buffer, parallel host reconnect + `voiceDictationStart`, atomic FIFO flush into
 * `VoiceDictationUploader`, and retryable audio retention if the host is unreachable on Stop.
 */
internal class VoiceDictationRunner(
    private val mutableState: MutableStateFlow<VoiceUiState>,
    private val scope: CoroutineScope,
    private val ioDispatcher: CoroutineDispatcher,
    private val capture: VoiceCaptureHandle,
    private val host: DictationHostBridge,
    private val startTimer: (() -> Unit) -> Unit,
    private val stopTimer: () -> Unit,
    private val endActiveCall: () -> Unit,
    private val showNotice: (String, DictationTarget?) -> Unit,
    private val handleRpcFailure: (Throwable, String, DictationTarget?) -> Unit,
) {
    private var dictationCallback: ((String, Boolean) -> Unit)? = null
    private var dictationUploader: VoiceDictationUploader? = null
    private var dictationBuffer: BufferedDictationAudio? = null
    private var dictationHostWatch: (() -> Unit)? = null
    private var retainedAudio: RetainedDictationAudio? = null
    private var dictationAttempt = 0L
    private var nextDictation: (() -> Unit)? = null

    fun start(
        target: DictationTarget,
        onFinished: (text: String, sendImmediately: Boolean) -> Unit,
    ) {
        if (mutableState.value.call.active) endActiveCall()
        val current = mutableState.value.dictation
        if (current.active) {
            if (current.target?.sameComposer(target) == true) return
            nextDictation = { start(target, onFinished) }
            stop(sendImmediately = false)
            return
        }
        if (host.deviceAccess(target.core) == DeviceAccess.WATCH) {
            logVoiceWarning("Voice dictation blocked: host is watch-only (core=${target.core})")
            showNotice(WATCH_ONLY_DICTATION_NOTICE, target)
            return
        }
        discardPending()
        val attempt = ++dictationAttempt
        val buffer = BufferedDictationAudio()
        dictationCallback = onFinished
        dictationBuffer = buffer
        val listening =
            DictationSession(
                phase = DictationPhase.LISTENING,
                target = target,
                levels = List(WAVE_BAR_COUNT) { IDLE_LEVEL },
                connectingHost = true,
            )
        mutableState.update { it.copy(notice = null, dictation = listening) }
        startTimer { mutableState.update(VoiceUiState::withDictationTick) }
        val started =
            capture.start(
                preferVoiceRecognition = true,
                onLevel = { level ->
                    scope.launch { mutableState.update { it.withDictationLevel(level, WAVE_BAR_COUNT) } }
                },
                onChunk = { chunk -> onCapturedChunk(buffer, chunk) },
                onError = { msg ->
                    scope.launch {
                        showNotice(msg, target)
                        cancel()
                    }
                },
            )
        if (!started) {
            cancel()
            return
        }
        scope.launch { establishRemote(attempt, target, buffer) }
    }

    fun stop(sendImmediately: Boolean) {
        val current = mutableState.value.dictation
        if (!current.active || current.phase == DictationPhase.CLEANING) return
        val attempt = dictationAttempt
        val captureStopJob = capture.stop(flushPending = true)
        stopTimer()
        mutableState.update { it.copy(dictation = it.dictation.copy(phase = DictationPhase.CLEANING)) }
        val stopCtx =
            DictationStopContext(
                attempt = attempt,
                session = current,
                sendImmediately = sendImmediately,
                buffer = dictationBuffer,
                uploader = dictationUploader,
                callback = dictationCallback,
            )
        dictationBuffer = null
        dictationCallback = null
        dictationUploader = null
        scope.launch {
            withTimeoutOrNull(STOP_FLUSH_TIMEOUT_MS) { captureStopJob?.join() }
            finishStop(stopCtx)
        }
    }

    fun retryPending(onFinished: ((String, Boolean) -> Unit)? = null) {
        val retained = retainedAudio ?: return
        if (mutableState.value.dictation.active) return
        val effective = if (onFinished != null) retained.copy(callback = onFinished) else retained
        val attempt = ++dictationAttempt
        retainedAudio = null
        mutableState.update {
            it.copy(
                notice = null,
                dictation =
                    DictationSession(
                        phase = DictationPhase.CLEANING,
                        target = effective.target,
                        connectingHost = true,
                        bufferedBytes = effective.totalBytes,
                        bufferedDurationMs = effective.durationMs,
                    ),
            )
        }
        scope.launch {
            val watch = host.watchHost(effective.target.core)
            try {
                val outcome =
                    uploadRetainedDictation(
                        retained = effective,
                        polish = mutableState.value.config.cleanupDictation,
                        ioDispatcher = ioDispatcher,
                        lookupConnection = host.lookupWritableConnection,
                        awaitHostOpen = host.awaitHostConnection,
                        waitTimeoutMs = RETRY_CONNECT_WAIT_MS,
                    )
                if (dictationAttempt != attempt) return@launch
                applyPreBufferOutcome(outcome, effective)
            } finally {
                watch?.invoke()
            }
        }
    }

    fun discardPending() {
        retainedAudio = null
        if (mutableState.value.dictation.phase == DictationPhase.RETRY_PENDING) {
            mutableState.update { it.copy(dictation = DictationSession()) }
        }
    }

    fun cancel() {
        dictationAttempt += 1L
        nextDictation = null
        val current = mutableState.value.dictation
        capture.stop(flushPending = false)
        stopTimer()
        dictationUploader?.cancel()
        dictationUploader = null
        dictationBuffer?.clear()
        dictationBuffer = null
        dictationCallback = null
        retainedAudio = null
        releaseHostWatch()
        mutableState.update { it.copy(dictation = DictationSession()) }
        val sessionId = current.sessionId ?: return
        val core = current.target?.core ?: return
        val conn =
            (host.lookupWritableConnection(core) as? WritableConnectionLookup.Open)?.connection
                ?: return logVoiceWarning("Dictation not discarded on the host, it is away (sessionId=$sessionId)")
        discardRemote(conn, sessionId)
    }

    private fun onCapturedChunk(
        buffer: BufferedDictationAudio,
        chunk: VoiceAudioChunk,
    ) {
        val stats = buffer.onChunk(chunk)
        scope.launch {
            mutableState.update { state ->
                val dict = state.dictation
                if (dict.phase != DictationPhase.LISTENING) return@update state
                val updated =
                    dict.copy(
                        bufferedBytes = stats.bufferedBytes,
                        bufferedDurationMs = stats.durationMs,
                        bufferTruncated = stats.truncated,
                    )
                state.copy(dictation = updated)
            }
        }
    }

    private suspend fun establishRemote(
        attempt: Long,
        target: DictationTarget,
        buffer: BufferedDictationAudio,
    ) {
        releaseHostWatch()
        dictationHostWatch = host.watchHost(target.core)
        val conn = resolveConnectionForStart(target) ?: return
        if (dictationAttempt != attempt || mutableState.value.dictation.phase != DictationPhase.LISTENING) return
        val polish = mutableState.value.config.cleanupDictation
        val params = VoiceWire.encodeDictationStart(target, polish, VOICE_SAMPLE_RATE_HZ)
        val startRes = withContext(ioDispatcher) { runCatching { conn.call("voiceDictationStart", params) } }
        val sessionId =
            startRes.fold(
                onSuccess = { raw -> VoiceWire.extractString(raw, "sessionId", "id") },
                onFailure = { err ->
                    logVoiceWarning("voiceDictationStart failed (target=$target)", err)
                    if (!isTransientConnectionError(err)) {
                        handleRpcFailure(err, "Could not start voice dictation on this host.", target)
                        cancel()
                    }
                    return
                },
            )
        if (sessionId == null) {
            showNotice("Host returned an invalid dictation session.", target)
            cancel()
            return
        }
        if (dictationAttempt != attempt || mutableState.value.dictation.phase != DictationPhase.LISTENING) {
            discardRemote(conn, sessionId)
            return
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
        buffer.attachUploader(uploader)
        mutableState.update {
            it.copy(dictation = it.dictation.copy(sessionId = sessionId, connectingHost = false))
        }
    }

    private suspend fun resolveConnectionForStart(target: DictationTarget): ConnectionInterface? =
        when (val lookup = host.lookupWritableConnection(target.core)) {
            is WritableConnectionLookup.Open -> lookup.connection
            WritableConnectionLookup.WatchOnly -> {
                showNotice(WATCH_ONLY_DICTATION_NOTICE, target)
                cancel()
                null
            }
            WritableConnectionLookup.Offline -> host.awaitHostConnection(target.core, LISTEN_CONNECT_WAIT_MS)
        }

    private suspend fun finishStop(ctx: DictationStopContext) {
        val retained = ctx.buildRetained()
        val polish = mutableState.value.config.cleanupDictation
        val sessionId = ctx.session.sessionId
        when {
            sessionId != null -> finishLiveStop(ctx, sessionId, polish, retained)
            retained != null -> {
                val outcome =
                    uploadRetainedDictation(
                        retained = retained,
                        polish = polish,
                        ioDispatcher = ioDispatcher,
                        lookupConnection = host.lookupWritableConnection,
                        awaitHostOpen = host.awaitHostConnection,
                        waitTimeoutMs = STOP_CONNECT_GRACE_MS,
                    )
                if (dictationAttempt != ctx.attempt) return
                applyPreBufferOutcome(outcome, retained)
            }
            else -> {
                ctx.buffer?.clear()
                releaseHostWatch()
                mutableState.update { it.copy(dictation = DictationSession()) }
                showNotice("Dictation stopped before recording started.", ctx.session.target)
            }
        }
        nextDictation?.also { nextDictation = null }?.invoke()
    }

    private suspend fun finishLiveStop(
        ctx: DictationStopContext,
        sessionId: String,
        polish: Boolean,
        retained: RetainedDictationAudio?,
    ) {
        val uploadError = ctx.uploader?.flushAndClose()
        if (dictationAttempt != ctx.attempt) return
        val stopInput =
            requestDictationStop(
                ctx.session.target?.core,
                sessionId,
                polish,
                ioDispatcher,
                host.lookupWritableConnection,
            )
        if (dictationAttempt != ctx.attempt) return
        val transientFailure =
            stopInput is DictationStopInput.Completed &&
                stopInput.result.exceptionOrNull()?.let(::isTransientConnectionError) == true
        if ((stopInput is DictationStopInput.HostDisconnected || transientFailure) && retained != null) {
            holdRetryable(
                retained,
                "Host disconnected before dictation finished. Your recording is saved — tap Retry.",
            )
            return
        }
        ctx.buffer?.clear()
        releaseHostWatch()
        mutableState.update { it.copy(dictation = DictationSession()) }
        when (val outcome = resolveDictationStop(stopInput, uploadError)) {
            is DictationStopOutcome.Transcript -> ctx.callback?.invoke(outcome.text, ctx.sendImmediately)
            is DictationStopOutcome.Notice -> {
                if (outcome.unsupportedRpc) mutableState.update { it.copy(coreVoiceSupported = false) }
                showNotice(outcome.message, ctx.session.target)
            }
        }
    }

    private fun applyPreBufferOutcome(
        outcome: PreBufferFlushOutcome,
        retained: RetainedDictationAudio,
    ) {
        when (outcome) {
            is PreBufferFlushOutcome.Transcript -> {
                retainedAudio = null
                releaseHostWatch()
                mutableState.update { it.copy(dictation = DictationSession()) }
                retained.callback(outcome.text, retained.sendImmediately)
            }
            is PreBufferFlushOutcome.Retryable -> holdRetryable(retained, outcome.reason)
            is PreBufferFlushOutcome.TerminalNotice -> {
                retainedAudio = null
                releaseHostWatch()
                if (outcome.unsupportedRpc) mutableState.update { it.copy(coreVoiceSupported = false) }
                mutableState.update { it.copy(dictation = DictationSession()) }
                showNotice(outcome.message, retained.target)
            }
        }
    }

    private fun holdRetryable(
        retained: RetainedDictationAudio,
        reason: String,
    ) {
        retainedAudio = retained
        releaseHostWatch()
        val pending = PendingRetryDictation(retained.target, retained.totalBytes, retained.durationMs, reason)
        val session =
            DictationSession(
                phase = DictationPhase.RETRY_PENDING,
                target = retained.target,
                bufferedBytes = retained.totalBytes,
                bufferedDurationMs = retained.durationMs,
                retryPending = pending,
            )
        mutableState.update { it.copy(notice = VoiceNotice(reason, target = retained.target), dictation = session) }
    }

    private fun releaseHostWatch() {
        dictationHostWatch?.invoke()
        dictationHostWatch = null
    }

    private fun discardRemote(
        conn: ConnectionInterface,
        sessionId: String,
    ) {
        scope.launch(ioDispatcher) {
            runCatching { conn.call("voiceDictationStop", VoiceWire.encodeDictationStop(sessionId, true)) }
        }
    }

    private companion object {
        const val WAVE_BAR_COUNT = 22
        const val IDLE_LEVEL = 0.08f
        const val STOP_FLUSH_TIMEOUT_MS = 350L
        const val LISTEN_CONNECT_WAIT_MS = 120_000L
        const val STOP_CONNECT_GRACE_MS = 4_000L
        const val RETRY_CONNECT_WAIT_MS = 8_000L
    }
}
