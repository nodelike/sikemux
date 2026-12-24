package com.nodelike.sikemux.voice

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.launch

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

internal sealed interface DictationStopOutcome {
    data class Transcript(val text: String) : DictationStopOutcome

    data class Notice(val message: String, val unsupportedRpc: Boolean = false) : DictationStopOutcome
}

internal fun resolveDictationStop(
    stopResult: Result<String>?,
    uploadError: Throwable?,
): DictationStopOutcome {
    if (stopResult == null) {
        return DictationStopOutcome.Notice("Host disconnected before dictation finished.")
    }
    return stopResult.fold(
        onSuccess = { raw ->
            val text = VoiceWire.parseDictationTranscript(raw).orEmpty()
            when {
                text.isNotEmpty() -> DictationStopOutcome.Transcript(text)
                uploadError != null ->
                    DictationStopOutcome.Notice(
                        message = VoiceWire.formatRpcError(uploadError, "Could not stream audio to the host."),
                        unsupportedRpc = VoiceWire.isUnsupportedRpc(uploadError),
                    )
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
}

internal fun VoiceUiState.withDictationLevel(
    level: Float,
    barCount: Int,
): VoiceUiState {
    if (dictation.phase != DictationPhase.LISTENING) return this
    val levels = (dictation.levels.drop(1) + level).takeLast(barCount)
    return copy(dictation = dictation.copy(levels = levels))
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
