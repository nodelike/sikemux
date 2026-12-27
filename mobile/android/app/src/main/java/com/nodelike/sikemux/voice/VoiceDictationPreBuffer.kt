package com.nodelike.sikemux.voice

import com.nodelike.sikemux.core.DeviceAccess
import com.nodelike.sikemux.core.HostPhase
import com.nodelike.sikemux.core.Hub
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import uniffi.sikemux_mobile.ConnectionInterface

internal const val WAVE_BAR_COUNT = 22
internal const val IDLE_LEVEL = 0.08f
internal const val STOP_FLUSH_TIMEOUT_MS = 350L
internal const val LISTEN_CONNECT_WAIT_MS = 120_000L
internal const val STOP_CONNECT_GRACE_MS = 4_000L
internal const val RETRY_CONNECT_WAIT_MS = 8_000L

internal fun CoroutineScope.discardRemoteDictation(
    ioDispatcher: CoroutineDispatcher,
    connection: ConnectionInterface,
    sessionId: String,
) {
    launch(ioDispatcher) {
        runCatching { connection.call("voiceDictationStop", VoiceWire.encodeDictationStop(sessionId, true)) }
    }
}

internal fun startHubHostWatch(
    hub: Hub,
    core: String,
): () -> Unit {
    val watch = hub.watch(core)
    if (hub.live(core).currentSnapshot.phase is HostPhase.Offline) {
        hub.retry(core)
    }
    return { watch.close() }
}

internal suspend fun awaitHubHostConnection(
    hub: Hub,
    core: String,
    timeoutMs: Long,
): ConnectionInterface? {
    val live = hub.live(core)
    live.connection?.takeIf { it.isOpen() }?.let { return it }
    if (live.currentSnapshot.phase is HostPhase.Offline) {
        hub.retry(core)
    }
    withTimeoutOrNull(timeoutMs) {
        live.state.first { it.isOpen || it.settled }
    }
    return live.connection?.takeIf { it.isOpen() }
}

internal class DictationHostBridge(
    val deviceAccess: (String) -> DeviceAccess?,
    val lookupWritableConnection: (String) -> WritableConnectionLookup,
    val watchHost: (String) -> (() -> Unit)?,
    val awaitHostConnection: suspend (String, Long) -> ConnectionInterface?,
)

internal class DictationStopContext(
    val attempt: Long,
    val session: DictationSession,
    val sendImmediately: Boolean,
    val buffer: BufferedDictationAudio?,
    val uploader: VoiceDictationUploader?,
    val callback: ((String, Boolean) -> Unit)?,
    private val lastWords: Job?,
) {
    suspend fun awaitLastWords() {
        withTimeoutOrNull(STOP_FLUSH_TIMEOUT_MS) { lastWords?.join() }
    }

    fun buildRetained(): RetainedDictationAudio? {
        val target = session.target ?: return null
        val cb = callback ?: return null
        val chunks = buffer?.retainedSnapshot().orEmpty()
        if (chunks.isEmpty()) return null
        val stats = buffer?.retainedStats() ?: RingBufferStats()
        return RetainedDictationAudio(target, chunks, stats.durationMs, sendImmediately, cb)
    }
}

internal data class RetainedDictationAudio(
    val target: DictationTarget,
    val chunks: List<VoiceAudioChunk>,
    val durationMs: Int,
    val sendImmediately: Boolean,
    val callback: (String, Boolean) -> Unit,
) {
    val totalBytes: Int get() = chunks.sumOf { it.pcm16.size }

    fun sendingAgain() =
        DictationSession(
            phase = DictationPhase.CLEANING,
            target = target,
            connectingHost = true,
            bufferedBytes = totalBytes,
            bufferedDurationMs = durationMs,
        )

    fun heldForRetry(failure: PreBufferFlushOutcome.Retryable) =
        DictationSession(
            phase = DictationPhase.RETRY_PENDING,
            target = target,
            bufferedBytes = totalBytes,
            bufferedDurationMs = durationMs,
            retryPending = PendingRetryDictation(target, totalBytes, durationMs, failure.reason, failure.refused),
        )
}

internal fun listeningTo(target: DictationTarget) =
    DictationSession(
        phase = DictationPhase.LISTENING,
        target = target,
        levels = List(WAVE_BAR_COUNT) { IDLE_LEVEL },
        connectingHost = true,
    )

internal sealed interface PreBufferFlushOutcome {
    data class Transcript(val text: String) : PreBufferFlushOutcome

    /** The recording is kept. When [refused], the same host will most likely say no again. */
    data class Retryable(
        val reason: String,
        val refused: Boolean = false,
        val unsupportedRpc: Boolean = false,
    ) : PreBufferFlushOutcome

    data class TerminalNotice(val message: String) : PreBufferFlushOutcome
}

internal val WatchOnlyRefusal = PreBufferFlushOutcome.Retryable(WATCH_ONLY_DICTATION_NOTICE, refused = true)

internal sealed interface HostDictationStart {
    data class Opened(val sessionId: String) : HostDictationStart

    data class Failed(val failure: PreBufferFlushOutcome.Retryable) : HostDictationStart
}

internal suspend fun openHostDictation(
    conn: ConnectionInterface,
    target: DictationTarget,
    polish: Boolean,
    ioDispatcher: CoroutineDispatcher,
): HostDictationStart {
    val params = VoiceWire.encodeDictationStart(target, polish, VOICE_SAMPLE_RATE_HZ)
    val started = withContext(ioDispatcher) { runCatching { conn.call("voiceDictationStart", params) } }
    return started.fold(
        onSuccess = { raw ->
            VoiceWire.extractString(raw, "sessionId", "id")?.let(HostDictationStart::Opened)
                ?: HostDictationStart.Failed(
                    PreBufferFlushOutcome.Retryable("Host returned an invalid dictation session.", refused = true),
                )
        },
        onFailure = { err ->
            if (err is CancellationException) throw err
            logVoiceWarning("voiceDictationStart failed (target=$target)", err)
            HostDictationStart.Failed(retryableFailure(err, "Could not start voice dictation on this host."))
        },
    )
}

internal suspend fun uploadRetainedDictation(
    retained: RetainedDictationAudio,
    polish: Boolean,
    ioDispatcher: CoroutineDispatcher,
    lookupConnection: (String) -> WritableConnectionLookup,
    awaitHostOpen: suspend (String, Long) -> ConnectionInterface?,
    waitTimeoutMs: Long,
    onPartial: (String) -> Unit = {},
): PreBufferFlushOutcome {
    val core = retained.target.core
    val conn =
        when (val lookup = lookupConnection(core)) {
            WritableConnectionLookup.WatchOnly -> return WatchOnlyRefusal
            is WritableConnectionLookup.Open -> lookup.connection
            WritableConnectionLookup.Offline ->
                withTimeoutOrNull(waitTimeoutMs) { awaitHostOpen(core, waitTimeoutMs) }
                    ?: return PreBufferFlushOutcome.Retryable(
                        "Host is still offline. Your recording is saved — tap Retry when reconnected.",
                    )
        }
    return streamAndFinishRetained(conn, retained, polish, ioDispatcher, onPartial)
}

private suspend fun streamAndFinishRetained(
    conn: ConnectionInterface,
    retained: RetainedDictationAudio,
    polish: Boolean,
    ioDispatcher: CoroutineDispatcher,
    onPartial: (String) -> Unit,
): PreBufferFlushOutcome {
    val sessionId =
        when (val started = openHostDictation(conn, retained.target, polish, ioDispatcher)) {
            is HostDictationStart.Opened -> started.sessionId
            is HostDictationStart.Failed -> return started.failure
        }

    var uploadError: Throwable? = null
    val lastIndex = retained.chunks.lastIndex
    for ((index, chunk) in retained.chunks.withIndex()) {
        val outbound = chunk.copy(sequence = (index + 1).toLong(), isFinal = index == lastIndex)
        val payload = VoiceWire.encodeAudioChunk(sessionId, outbound)
        val chunkRes = withContext(ioDispatcher) { runCatching { conn.call("voiceDictationAudio", payload) } }
        chunkRes
            .onSuccess { raw -> VoiceWire.parseDictationPartial(raw)?.let(onPartial) }
            .onFailure { err ->
                if (err is CancellationException) throw err
                if (uploadError == null) uploadError = err
            }
        if (uploadError != null && !conn.isOpen()) {
            return PreBufferFlushOutcome.Retryable("Host disconnected while uploading audio. Tap Retry to send.")
        }
    }

    val stopParams = VoiceWire.encodeDictationStop(sessionId, cancel = false, polish = polish)
    val stopRes = withContext(ioDispatcher) { runCatching { conn.call("voiceDictationStop", stopParams) } }
    return resolveRetainedStop(stopRes, uploadError, conn.isOpen())
}

private fun resolveRetainedStop(
    stopRes: Result<String>,
    uploadError: Throwable?,
    connectionStillOpen: Boolean,
): PreBufferFlushOutcome =
    stopRes.fold(
        onSuccess = { raw ->
            val text = VoiceWire.parseDictationTranscript(raw).orEmpty()
            when {
                text.isNotEmpty() -> PreBufferFlushOutcome.Transcript(text)
                uploadError != null -> retryableFailure(uploadError, "Could not stream audio to the host.")
                else -> PreBufferFlushOutcome.TerminalNotice("No speech detected.")
            }
        },
        onFailure = { err ->
            if (err is CancellationException) throw err
            if (!connectionStillOpen || isTransientConnectionError(err)) {
                PreBufferFlushOutcome.Retryable("Host disconnected before transcription finished. Tap Retry.")
            } else {
                retryableFailure(err, "Voice dictation failed on the host.")
            }
        },
    )

/** Why a stop that brought no words back should keep the recording, or null when there is nothing to keep. */
internal fun worthKeeping(
    input: DictationStopInput,
    outcome: DictationStopOutcome,
    uploadError: Throwable?,
): PreBufferFlushOutcome.Retryable? {
    if (outcome !is DictationStopOutcome.Notice) return null
    val error = (input as? DictationStopInput.Completed)?.result?.exceptionOrNull() ?: uploadError
    val dropped = input is DictationStopInput.HostDisconnected || error?.let(::isTransientConnectionError) == true
    return when {
        dropped ->
            PreBufferFlushOutcome.Retryable(
                "Host disconnected before dictation finished. Your recording is saved — tap Retry.",
            )
        input is DictationStopInput.WatchOnly || error != null ->
            PreBufferFlushOutcome.Retryable(outcome.message, refused = true, outcome.unsupportedRpc)
        else -> null
    }
}

internal fun isTransientConnectionError(err: Throwable): Boolean {
    if (VoiceWire.isUnsupportedRpc(err)) return false
    val msg = err.message.orEmpty().lowercase()
    return msg.contains("disconnect") ||
        msg.contains("offline") ||
        msg.contains("closed") ||
        msg.contains("unreachable") ||
        msg.contains("timeout") ||
        msg.contains("connection")
}

private fun retryableFailure(
    err: Throwable,
    fallback: String,
) = PreBufferFlushOutcome.Retryable(
    reason = VoiceWire.formatRpcError(err, fallback),
    refused = !isTransientConnectionError(err),
    unsupportedRpc = VoiceWire.isUnsupportedRpc(err),
)
