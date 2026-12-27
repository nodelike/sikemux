package com.nodelike.sikemux.voice

import com.nodelike.sikemux.core.DeviceAccess
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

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
        mutableState.update { it.copy(notice = null, dictation = listeningTo(target)) }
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
        val ctx = endListening(sendImmediately)
        scope.launch {
            ctx.awaitLastWords()
            finishStop(ctx)
        }
    }

    private fun endListening(sendImmediately: Boolean): DictationStopContext {
        val ctx =
            DictationStopContext(
                attempt = dictationAttempt,
                session = mutableState.value.dictation,
                sendImmediately = sendImmediately,
                buffer = dictationBuffer,
                uploader = dictationUploader,
                callback = dictationCallback,
                lastWords = capture.stop(flushPending = true),
            )
        stopTimer()
        mutableState.update { it.copy(dictation = it.dictation.copy(phase = DictationPhase.CLEANING)) }
        dictationBuffer = null
        dictationCallback = null
        dictationUploader = null
        return ctx
    }

    fun retryPending(onFinished: ((String, Boolean) -> Unit)? = null) {
        val retained = retainedAudio ?: return
        if (mutableState.value.dictation.active) return
        val effective = if (onFinished != null) retained.copy(callback = onFinished) else retained
        val attempt = ++dictationAttempt
        retainedAudio = null
        mutableState.update { it.copy(notice = null, dictation = effective.sendingAgain()) }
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
        discardOnHost(current)
    }

    private fun discardOnHost(session: DictationSession) {
        val sessionId = session.sessionId ?: return
        val core = session.target?.core ?: return
        val conn =
            (host.lookupWritableConnection(core) as? WritableConnectionLookup.Open)?.connection
                ?: return logVoiceWarning("Dictation not discarded on the host, it is away (sessionId=$sessionId)")
        scope.discardRemoteDictation(ioDispatcher, conn, sessionId)
    }

    /**
     * Points words being heard, or audio held for a retry, at another chat. The microphone never stops:
     * another host is sent everything heard so far.
     */
    fun retarget(target: DictationTarget) {
        val current = mutableState.value.dictation
        val from = current.target ?: return
        if (from == target || host.deviceAccess(target.core) == DeviceAccess.WATCH) return
        when (current.phase) {
            DictationPhase.RETRY_PENDING -> {
                retainedAudio = retainedAudio?.copy(target = target)
                val pending = current.retryPending?.copy(target = target)
                mutableState.update {
                    it.copy(notice = null, dictation = it.dictation.copy(target = target, retryPending = pending))
                }
            }
            DictationPhase.LISTENING -> if (from.core == target.core) keepHost(target) else changeHost(current, target)
            else -> Unit
        }
    }

    private fun keepHost(target: DictationTarget) =
        mutableState.update { it.copy(dictation = it.dictation.copy(target = target)) }

    private fun changeHost(
        current: DictationSession,
        target: DictationTarget,
    ) {
        val buffer = dictationBuffer ?: return
        val attempt = ++dictationAttempt
        dictationUploader?.cancel()
        dictationUploader = null
        buffer.rewind()
        discardOnHost(current)
        mutableState.update {
            val moved = it.dictation.copy(sessionId = null, target = target, transcript = "", connectingHost = true)
            it.copy(dictation = moved)
        }
        scope.launch { establishRemote(attempt, target, buffer) }
    }

    private fun onCapturedChunk(
        buffer: BufferedDictationAudio,
        chunk: VoiceAudioChunk,
    ) {
        val stats = buffer.onChunk(chunk)
        scope.launch {
            mutableState.update { it.withDictationBuffered(stats) }
        }
    }

    private suspend fun establishRemote(
        attempt: Long,
        target: DictationTarget,
        buffer: BufferedDictationAudio,
    ) {
        releaseHostWatch()
        dictationHostWatch = host.watchHost(target.core)
        val conn =
            when (val lookup = host.lookupWritableConnection(target.core)) {
                is WritableConnectionLookup.Open -> lookup.connection
                WritableConnectionLookup.WatchOnly -> return holdRefused(attempt, WatchOnlyRefusal)
                WritableConnectionLookup.Offline ->
                    host.awaitHostConnection(target.core, LISTEN_CONNECT_WAIT_MS) ?: return
            }
        if (dictationAttempt != attempt || mutableState.value.dictation.phase != DictationPhase.LISTENING) return
        val polish = mutableState.value.config.cleanupDictation
        val sessionId =
            when (val started = openHostDictation(conn, target, polish, ioDispatcher)) {
                is HostDictationStart.Opened -> started.sessionId
                is HostDictationStart.Failed -> {
                    if (started.failure.refused) holdRefused(attempt, started.failure)
                    return
                }
            }
        if (dictationAttempt != attempt || mutableState.value.dictation.phase != DictationPhase.LISTENING) {
            scope.discardRemoteDictation(ioDispatcher, conn, sessionId)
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

    /** Stops listening when the host says no, keeping what was said for another try or another host. */
    private suspend fun holdRefused(
        attempt: Long,
        failure: PreBufferFlushOutcome.Retryable,
    ) {
        if (dictationAttempt != attempt || mutableState.value.dictation.phase != DictationPhase.LISTENING) return
        val ctx = endListening(sendImmediately = false)
        ctx.awaitLastWords()
        if (dictationAttempt != attempt) return
        val retained = ctx.buildRetained()
        if (retained != null) holdRetryable(retained, failure) else endWithNotice(failure, ctx.session.target)
        runNextDictation()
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
        runNextDictation()
    }

    private fun runNextDictation() {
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
        val outcome = resolveDictationStop(stopInput, uploadError)
        val failure = worthKeeping(stopInput, outcome, uploadError)
        if (failure != null && retained != null) {
            holdRetryable(retained, failure)
            return
        }
        ctx.buffer?.clear()
        releaseHostWatch()
        mutableState.update { it.copy(dictation = DictationSession()) }
        when (outcome) {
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
            is PreBufferFlushOutcome.Retryable -> holdRetryable(retained, outcome)
            is PreBufferFlushOutcome.TerminalNotice -> {
                retainedAudio = null
                releaseHostWatch()
                mutableState.update { it.copy(dictation = DictationSession()) }
                showNotice(outcome.message, retained.target)
            }
        }
    }

    private fun holdRetryable(
        retained: RetainedDictationAudio,
        failure: PreBufferFlushOutcome.Retryable,
    ) {
        retainedAudio = retained
        endWithNotice(failure, retained.target, retained.heldForRetry(failure))
    }

    private fun endWithNotice(
        failure: PreBufferFlushOutcome.Retryable,
        target: DictationTarget?,
        dictation: DictationSession = DictationSession(),
    ) {
        releaseHostWatch()
        mutableState.update {
            it.copy(
                notice = VoiceNotice(failure.reason, target = target),
                dictation = dictation,
                coreVoiceSupported = it.coreVoiceSupported && !failure.unsupportedRpc,
            )
        }
    }

    private fun releaseHostWatch() {
        dictationHostWatch?.invoke()
        dictationHostWatch = null
    }
}
