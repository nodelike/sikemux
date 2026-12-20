package com.nodelike.sikemux.chat.voice

import android.speech.SpeechRecognizer
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class DictationTest {
    private class FakeEngine : VoiceInputEngine {
        override val available = true
        var onState: ((VoiceInputState) -> Unit)? = null
        var stopped = false
        var cancelled = false

        override fun start(onState: (VoiceInputState) -> Unit) {
            this.onState = onState
        }

        override fun stop() {
            stopped = true
        }

        override fun cancel() {
            cancelled = true
            onState = null
        }

        override fun release() {
            onState = null
        }

        fun say(state: VoiceInputState) = onState?.invoke(state)
    }

    private var draft = ""
    private val problems = mutableListOf<String>()
    private val engine = FakeEngine()
    private val dictation = Dictation(engine, { draft }, { draft = it }, { problems += it })

    @Test
    fun `spoken words follow the draft with one space`() {
        assertEquals("hi", Transcript.join("", " hi "))
        assertEquals("fix it now", Transcript.join("fix it", "now"))
        assertEquals("fix it\nnow", Transcript.join("fix it\n", "now"))
        assertEquals("fix it ", Transcript.join("fix it ", "  "))
    }

    @Test
    fun `loudness maps to zero through one`() {
        assertEquals(0f, Transcript.level(-10f))
        assertEquals(0.5f, Transcript.level(4f))
        assertEquals(1f, Transcript.level(20f))
    }

    @Test
    fun `live words land after the draft and Done keeps them`() {
        draft = "Please"
        dictation.start()
        engine.say(VoiceInputState.Listening("look at", 0.4f))
        assertEquals("Please look at", draft)
        engine.say(VoiceInputState.Listening("look at the logs", 0.2f))
        assertEquals("Please look at the logs", draft)
        dictation.done()
        assertTrue(engine.stopped)
        engine.say(VoiceInputState.Idle)
        assertEquals("Please look at the logs", draft)
        assertFalse(dictation.listening)
    }

    @Test
    fun `Cancel puts back the draft from before the mic`() {
        draft = "keep this"
        dictation.start()
        engine.say(VoiceInputState.Listening("and drop this", 0f))
        dictation.cancel()
        assertTrue(engine.cancelled)
        assertEquals("keep this", draft)
        engine.say(VoiceInputState.Listening("late words", 0f))
        assertEquals("keep this", draft)
    }

    @Test
    fun `an error keeps what was heard and says why`() {
        dictation.start()
        engine.say(VoiceInputState.Listening("half a thought", 0f))
        engine.say(VoiceInputState.Error(Transcript.problem(SpeechRecognizer.ERROR_NETWORK)))
        assertEquals("half a thought", draft)
        assertEquals(listOf("Speech recognition needs a connection right now. Try again when online."), problems)
        assertFalse(dictation.listening)
    }

    @Test
    fun `every recognizer error reads without em dashes`() {
        (1..15).map(Transcript::problem).forEach { assertFalse(it.contains('—'), it) }
        assertEquals("Nothing was heard. Tap the mic and speak.", Transcript.problem(SpeechRecognizer.ERROR_NO_MATCH))
    }
}
