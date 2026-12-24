package com.nodelike.sikemux.chat.voice

import androidx.compose.runtime.Immutable

@Immutable
data class VoiceAudioFormat(
    val sampleRateHz: Int = 16_000,
    val channels: Int = 1,
    val encoding: String = "pcm16le",
)

@Immutable
data class VoiceAudioChunk(
    val pcmBase64: String,
    val rmsLevel: Float,
    val sequence: Long,
)

@Immutable
sealed interface VoiceCaptureState {
    data object Idle : VoiceCaptureState

    @Immutable
    data class Capturing(
        val rmsLevel: Float,
    ) : VoiceCaptureState

    @Immutable
    data class Error(
        val message: String,
    ) : VoiceCaptureState
}

// Clean microphone capture contract for the upcoming unified voice client (dictation and Live Duet).
// Android SpeechRecognizer is intentionally absent; the Sikemux core owns STT and Duet.
interface VoiceAudioCaptureEngine {
    val available: Boolean
    val format: VoiceAudioFormat

    fun start(
        onChunk: (VoiceAudioChunk) -> Unit,
        onState: (VoiceCaptureState) -> Unit,
    )

    fun stop()

    fun cancel()

    fun release()
}

object Transcript {
    private const val QUIET_DB = -2f
    private const val LOUD_DB = 10f

    // Joins spoken words onto what was already written, with one space between unless the text already breaks.
    fun join(
        before: String,
        spoken: String,
    ): String {
        val words = spoken.trim()
        if (words.isEmpty()) return before
        if (before.isEmpty() || before.last().isWhitespace()) return before + words
        return "$before $words"
    }

    fun level(rmsDb: Float): Float = ((rmsDb - QUIET_DB) / (LOUD_DB - QUIET_DB)).coerceIn(0f, 1f)
}
