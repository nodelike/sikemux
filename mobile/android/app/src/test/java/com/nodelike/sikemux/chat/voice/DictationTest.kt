package com.nodelike.sikemux.chat.voice

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Test

class DictationTest {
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
    fun `default audio capture format matches unified core pcm16k mono`() {
        val format = VoiceAudioFormat()
        assertEquals(16_000, format.sampleRateHz)
        assertEquals(1, format.channels)
        assertEquals("pcm16le", format.encoding)
    }
}
