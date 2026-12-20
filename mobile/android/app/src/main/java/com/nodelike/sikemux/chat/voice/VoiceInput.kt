package com.nodelike.sikemux.chat.voice

import android.speech.SpeechRecognizer
import androidx.compose.runtime.Immutable

@Immutable
sealed interface VoiceInputState {
    data object Idle : VoiceInputState

    // Everything heard this session so far, and how loud the voice is right now from 0 to 1.
    @Immutable
    data class Listening(
        val partialText: String,
        val rmsLevel: Float,
    ) : VoiceInputState

    @Immutable
    data class Error(
        val message: String,
    ) : VoiceInputState
}

// Something that turns the person's voice into words. Calls `onState` on the main thread until it reports Idle or Error.
interface VoiceInputEngine {
    val available: Boolean

    fun start(onState: (VoiceInputState) -> Unit)

    // Ends the session keeping what was heard.
    fun stop()

    // Ends the session silently, dropping what was heard.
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

    fun problem(code: Int): String =
        when (code) {
            SpeechRecognizer.ERROR_NETWORK,
            SpeechRecognizer.ERROR_NETWORK_TIMEOUT,
            SpeechRecognizer.ERROR_SERVER,
            SpeechRecognizer.ERROR_SERVER_DISCONNECTED,
            -> "Speech recognition needs a connection right now. Try again when online."
            SpeechRecognizer.ERROR_AUDIO -> "The microphone could not be read."
            SpeechRecognizer.ERROR_INSUFFICIENT_PERMISSIONS -> "Sikemux needs microphone access to listen."
            SpeechRecognizer.ERROR_RECOGNIZER_BUSY -> "Speech recognition is busy in another app."
            SpeechRecognizer.ERROR_TOO_MANY_REQUESTS -> "Too many dictations in a row. Wait a moment and try again."
            SpeechRecognizer.ERROR_NO_MATCH,
            SpeechRecognizer.ERROR_SPEECH_TIMEOUT,
            -> "Nothing was heard. Tap the mic and speak."
            SpeechRecognizer.ERROR_LANGUAGE_NOT_SUPPORTED,
            SpeechRecognizer.ERROR_LANGUAGE_UNAVAILABLE,
            -> "Speech recognition does not support this phone's language yet."
            else -> "Dictation stopped unexpectedly. Try again."
        }
}
