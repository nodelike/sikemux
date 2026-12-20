package com.nodelike.sikemux.chat.voice

import android.content.Context
import android.content.Intent
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.speech.RecognitionListener
import android.speech.RecognizerIntent
import android.speech.SpeechRecognizer

// The phone's own speech recognizer. It hears one utterance at a time, so a session keeps restarting it after each
// pause until the person taps Done or goes quiet.
class AndroidSpeechInputEngine(
    private val context: Context,
) : VoiceInputEngine {
    override val available: Boolean = SpeechRecognizer.isRecognitionAvailable(context)

    private val handler = Handler(Looper.getMainLooper())
    private val giveUp = Runnable { finish() }
    private val again = Runnable { recognizer?.startListening(intent()) }
    private val fresh = Runnable { listen() }
    private var recognizer: SpeechRecognizer? = null
    private var onState: ((VoiceInputState) -> Unit)? = null
    private var heard = ""
    private var partial = ""
    private var spoken = ""
    private var level = 0f
    private var finishing = false

    // Offline first where the phone has an on-device recognizer, dropped for good once its language pack is missing.
    private var preferOffline =
        Build.VERSION.SDK_INT >= Build.VERSION_CODES.S && SpeechRecognizer.isOnDeviceRecognitionAvailable(context)

    override fun start(onState: (VoiceInputState) -> Unit) {
        close(null)
        this.onState = onState
        heard = ""
        partial = ""
        spoken = ""
        level = 0f
        finishing = false
        listen()
    }

    override fun stop() {
        if (onState == null || finishing) return
        finishing = true
        recognizer?.stopListening()
        handler.postDelayed(giveUp, FINISH_WAIT_MS)
    }

    override fun cancel() = close(null)

    override fun release() = close(null)

    private fun listen() {
        recognizer?.destroy()
        recognizer =
            SpeechRecognizer.createSpeechRecognizer(context).also {
                it.setRecognitionListener(listener)
                it.startListening(intent())
            }
    }

    private fun intent(): Intent =
        Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH)
            .putExtra(RecognizerIntent.EXTRA_LANGUAGE_MODEL, RecognizerIntent.LANGUAGE_MODEL_FREE_FORM)
            .putExtra(RecognizerIntent.EXTRA_PARTIAL_RESULTS, true)
            .putExtra(RecognizerIntent.EXTRA_MAX_RESULTS, 1)
            .putExtra(RecognizerIntent.EXTRA_CALLING_PACKAGE, context.packageName)
            .putExtra(RecognizerIntent.EXTRA_PREFER_OFFLINE, preferOffline)

    private fun report() {
        onState?.invoke(VoiceInputState.Listening(spoken, level))
    }

    private fun hear(
        results: Bundle?,
        final: Boolean,
    ) {
        val best = results?.getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION)?.firstOrNull()
        if (final) {
            heard = Transcript.join(heard, best ?: partial)
            partial = ""
        } else if (best != null) {
            partial = best
        }
        spoken = Transcript.join(heard, partial)
        report()
    }

    // Ends the session with what was heard, the last unfinished words included.
    private fun finish() {
        if (onState == null) return
        heard = Transcript.join(heard, partial)
        partial = ""
        spoken = heard
        level = 0f
        report()
        close(VoiceInputState.Idle)
    }

    private fun close(last: VoiceInputState?) {
        handler.removeCallbacks(giveUp)
        handler.removeCallbacks(again)
        handler.removeCallbacks(fresh)
        recognizer?.let {
            it.cancel()
            it.destroy()
        }
        recognizer = null
        val told = onState
        onState = null
        if (last != null) told?.invoke(last)
    }

    private fun fail(code: Int) {
        val languageMissing =
            code == SpeechRecognizer.ERROR_LANGUAGE_NOT_SUPPORTED || code == SpeechRecognizer.ERROR_LANGUAGE_UNAVAILABLE
        val quiet = code == SpeechRecognizer.ERROR_NO_MATCH || code == SpeechRecognizer.ERROR_SPEECH_TIMEOUT
        when {
            finishing -> finish()
            languageMissing && preferOffline && spoken.isEmpty() -> {
                preferOffline = false
                handler.post(fresh)
            }
            quiet && spoken.isNotEmpty() -> finish()
            else -> close(VoiceInputState.Error(Transcript.problem(code)))
        }
    }

    private val listener =
        object : RecognitionListener {
            override fun onReadyForSpeech(params: Bundle?) = report()

            override fun onBeginningOfSpeech() = Unit

            override fun onRmsChanged(rmsdB: Float) {
                level = Transcript.level(rmsdB)
                report()
            }

            override fun onBufferReceived(buffer: ByteArray?) = Unit

            override fun onEndOfSpeech() {
                level = 0f
                report()
            }

            override fun onError(error: Int) = fail(error)

            override fun onResults(results: Bundle?) {
                hear(results, final = true)
                if (finishing) {
                    finish()
                } else {
                    handler.post(again)
                }
            }

            override fun onPartialResults(partialResults: Bundle?) = hear(partialResults, final = false)

            override fun onEvent(
                eventType: Int,
                params: Bundle?,
            ) = Unit
        }

    private companion object {
        const val FINISH_WAIT_MS = 1_500L
    }
}
