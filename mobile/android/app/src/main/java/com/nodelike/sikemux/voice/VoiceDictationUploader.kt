package com.nodelike.sikemux.voice

import android.util.Log
import com.nodelike.sikemux.core.DeviceAccess
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.sikemux_mobile.ConnectionInterface

internal const val VOICE_LOG_TAG = "SikemuxVoice"
internal const val WATCH_ONLY_DICTATION_NOTICE = "This host is watch-only and does not allow dictation."
internal const val WATCH_ONLY_CALL_NOTICE = "This host is watch-only and does not allow live voice calls."

internal fun logVoiceWarning(
    message: String,
    err: Throwable? = null,
) {
    runCatching {
        if (err != null) Log.w(VOICE_LOG_TAG, message, err) else Log.w(VOICE_LOG_TAG, message)
    }
}

internal sealed interface WritableConnectionLookup {
    data class Open(val connection: ConnectionInterface) : WritableConnectionLookup

    data object WatchOnly : WritableConnectionLookup

    data object Offline : WritableConnectionLookup
}

internal fun lookupWritableVoiceConnection(
    core: String,
    openConnections: () -> List<Pair<String, ConnectionInterface>>,
    deviceAccess: (String) -> DeviceAccess?,
): WritableConnectionLookup {
    if (deviceAccess(core) == DeviceAccess.WATCH) return WritableConnectionLookup.WatchOnly
    val conn = openConnections().firstOrNull { it.first == core }?.second?.takeIf { it.isOpen() }
    return if (conn != null) WritableConnectionLookup.Open(conn) else WritableConnectionLookup.Offline
}

internal fun WritableConnectionLookup.openOrNotify(
    core: String,
    action: String,
    offlineNotice: String,
    watchOnlyNotice: String,
    onNotice: (String) -> Unit,
): ConnectionInterface? =
    when (this) {
        is WritableConnectionLookup.Open -> connection
        WritableConnectionLookup.WatchOnly -> {
            logVoiceWarning("Voice $action blocked: host is watch-only (core=$core)")
            onNotice(watchOnlyNotice)
            null
        }
        WritableConnectionLookup.Offline -> {
            logVoiceWarning("Voice $action blocked: host is offline (core=$core)")
            onNotice(offlineNotice)
            null
        }
    }

/**
 * Streams dictation audio chunks to the host in strict sequence order and lets
 * `stopDictation` await every queued chunk before calling `voiceDictationStop`.
 */
internal class VoiceDictationUploader(
    scope: CoroutineScope,
    ioDispatcher: CoroutineDispatcher,
    private val sessionId: String,
    private val sendChunk: suspend (paramsJson: String) -> String,
    private val onPartial: (String) -> Unit,
) {
    private val queue = Channel<VoiceAudioChunk>(Channel.UNLIMITED)

    @Volatile
    private var firstError: Throwable? = null

    private val worker: Job =
        scope.launch(ioDispatcher) {
            for (chunk in queue) {
                val payload = VoiceWire.encodeAudioChunk(sessionId, chunk)
                runCatching { sendChunk(payload) }
                    .onSuccess { raw ->
                        VoiceWire.parseDictationPartial(raw)?.let(onPartial)
                    }
                    .onFailure { err ->
                        if (err is CancellationException) throw err
                        if (firstError == null) firstError = err
                    }
            }
        }

    fun enqueue(chunk: VoiceAudioChunk) {
        queue.trySend(chunk)
    }

    suspend fun flushAndClose(): Throwable? {
        queue.close()
        worker.join()
        return firstError
    }

    fun cancel() {
        queue.close()
        worker.cancel()
    }
}

internal sealed interface DictationStopInput {
    data class Completed(val result: Result<String>) : DictationStopInput

    data object MissingCore : DictationStopInput

    data object SessionNotReady : DictationStopInput

    data object WatchOnly : DictationStopInput

    data object HostDisconnected : DictationStopInput
}

internal sealed interface DictationStopOutcome {
    data class Transcript(val text: String) : DictationStopOutcome

    data class Notice(val message: String, val unsupportedRpc: Boolean = false) : DictationStopOutcome
}

internal suspend fun requestDictationStop(
    core: String?,
    sessionId: String?,
    polish: Boolean,
    ioDispatcher: CoroutineDispatcher,
    lookupConnection: (String) -> WritableConnectionLookup,
): DictationStopInput {
    if (core == null) {
        logVoiceWarning("Dictation stop aborted: missing core id (sessionId=$sessionId)")
        return DictationStopInput.MissingCore
    }
    if (sessionId == null) {
        logVoiceWarning("Dictation stop aborted: sessionId not ready yet (core=$core)")
        return DictationStopInput.SessionNotReady
    }
    return when (val lookup = lookupConnection(core)) {
        WritableConnectionLookup.WatchOnly -> {
            logVoiceWarning("Dictation stop aborted: host is watch-only (core=$core, sessionId=$sessionId)")
            DictationStopInput.WatchOnly
        }
        WritableConnectionLookup.Offline -> {
            logVoiceWarning("Dictation stop aborted: host disconnected (core=$core, sessionId=$sessionId)")
            DictationStopInput.HostDisconnected
        }
        is WritableConnectionLookup.Open -> {
            val params = VoiceWire.encodeDictationStop(sessionId, cancel = false, polish = polish)
            val result =
                withContext(ioDispatcher) { runCatching { lookup.connection.call("voiceDictationStop", params) } }
            result.onFailure { err ->
                logVoiceWarning("voiceDictationStop RPC failed (core=$core, sessionId=$sessionId)", err)
            }
            DictationStopInput.Completed(result)
        }
    }
}

internal fun resolveDictationStop(
    input: DictationStopInput,
    uploadError: Throwable?,
): DictationStopOutcome =
    when (input) {
        DictationStopInput.MissingCore ->
            DictationStopOutcome.Notice("Dictation session lost host context.")
        DictationStopInput.SessionNotReady ->
            DictationStopOutcome.Notice("Dictation stopped before recording started.")
        DictationStopInput.WatchOnly ->
            DictationStopOutcome.Notice(WATCH_ONLY_DICTATION_NOTICE)
        DictationStopInput.HostDisconnected ->
            DictationStopOutcome.Notice("Host disconnected before dictation finished.")
        is DictationStopInput.Completed -> resolveCompletedDictationStop(input.result, uploadError)
    }

private fun resolveCompletedDictationStop(
    stopResult: Result<String>,
    uploadError: Throwable?,
): DictationStopOutcome =
    stopResult.fold(
        onSuccess = { raw ->
            val text = VoiceWire.parseDictationTranscript(raw).orEmpty()
            when {
                text.isNotEmpty() -> DictationStopOutcome.Transcript(text)
                uploadError != null -> {
                    logVoiceWarning("Dictation completed empty after audio upload failure", uploadError)
                    DictationStopOutcome.Notice(
                        message = VoiceWire.formatRpcError(uploadError, "Could not stream audio to the host."),
                        unsupportedRpc = VoiceWire.isUnsupportedRpc(uploadError),
                    )
                }
                else -> DictationStopOutcome.Notice("No speech detected.")
            }
        },
        onFailure = { err ->
            DictationStopOutcome.Notice(
                message = VoiceWire.formatRpcError(err, "Voice dictation failed on the host."),
                unsupportedRpc = VoiceWire.isUnsupportedRpc(err),
            )
        },
    )

internal fun VoiceUiState.withDictationLevel(
    level: Float,
    barCount: Int,
): VoiceUiState {
    if (dictation.phase != DictationPhase.LISTENING) return this
    val levels = (dictation.levels.drop(1) + level).takeLast(barCount)
    return copy(dictation = dictation.copy(levels = levels))
}

internal fun VoiceUiState.withDictationBuffered(stats: RingBufferStats): VoiceUiState {
    if (dictation.phase != DictationPhase.LISTENING) return this
    val buffered =
        dictation.copy(
            bufferedBytes = stats.bufferedBytes,
            bufferedDurationMs = stats.durationMs,
            bufferTruncated = stats.truncated,
        )
    return copy(dictation = buffered)
}

internal fun VoiceUiState.withDictationPartial(
    sessionId: String,
    partial: String,
): VoiceUiState {
    if (!dictation.active || dictation.sessionId != sessionId) return this
    return copy(dictation = dictation.copy(transcript = partial))
}

internal fun VoiceUiState.withCallLevel(level: Float): VoiceUiState {
    if (!call.active || call.muted) return this
    val phase = if (call.phase == VoiceCallPhase.BARGE_IN) VoiceCallPhase.LISTENING else call.phase
    return copy(call = call.copy(phase = phase, rmsLevel = level))
}

internal fun VoiceUiState.withMutedToggled(): VoiceUiState {
    if (!call.active) return this
    val nextMuted = !call.muted
    val nextCall =
        call.copy(
            muted = nextMuted,
            phase = if (nextMuted) VoiceCallPhase.MUTED else VoiceCallPhase.LISTENING,
            rmsLevel = if (nextMuted) 0f else call.rmsLevel,
        )
    return copy(call = nextCall)
}

internal fun VoiceUiState.withDictationTick(): VoiceUiState =
    if (!dictation.active) this else copy(dictation = dictation.copy(elapsedSec = dictation.elapsedSec + 1))

internal fun VoiceUiState.withCallTick(): VoiceUiState =
    if (!call.active) this else copy(call = call.copy(elapsedSec = call.elapsedSec + 1))
