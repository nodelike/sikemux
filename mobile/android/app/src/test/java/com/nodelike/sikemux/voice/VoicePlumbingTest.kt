package com.nodelike.sikemux.voice

import com.nodelike.sikemux.core.WireJson
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.boolean
import kotlinx.serialization.json.int
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.long
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertNotNull
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.Base64

class VoicePlumbingTest {
    @Test
    fun `audio chunk and dictation start match core wire contract`() {
        val pcm = byteArrayOf(1, 2, 3, 4)
        val chunkJson =
            VoiceWire.encodeAudioChunk(
                sessionId = "vd-42",
                chunk = VoiceAudioChunk(pcm16 = pcm, rms = 0.5f, sequence = 3L, isFinal = true),
            )
        val chunkObj = WireJson.parseToJsonElement(chunkJson).jsonObject
        assertEquals("vd-42", chunkObj["sessionId"]?.jsonPrimitive?.content)
        assertEquals(Base64.getEncoder().encodeToString(pcm), chunkObj["audioBase64"]?.jsonPrimitive?.content)
        assertEquals(3L, chunkObj["sequence"]?.jsonPrimitive?.long)
        assertEquals(true, chunkObj["isFinal"]?.jsonPrimitive?.boolean)
        assertNull(chunkObj["pcm16Base64"])
        assertNull(chunkObj["seq"])

        val chat = DictationTarget.chat("host", "agent-1")
        val startJson = VoiceWire.encodeDictationStart(chat, polish = true, sampleRateHz = 16_000)
        val startObj = WireJson.parseToJsonElement(startJson).jsonObject
        assertEquals("agent-1", startObj["agentId"]?.jsonPrimitive?.content)
        assertEquals(true, startObj["polish"]?.jsonPrimitive?.boolean)
        assertEquals(16_000, startObj["sampleRateHz"]?.jsonPrimitive?.int)
        assertEquals(1, startObj["channels"]?.jsonPrimitive?.int)
        assertEquals("pcm16le", startObj["encoding"]?.jsonPrimitive?.content)
        assertNull(startObj["cleanup"])
    }

    @Test
    fun `config and call wire payloads match core schema`() {
        val offline = VoiceConfig(engine = VoiceEngineChoice.OFFLINE, cleanupDictation = false)
        val encoded = WireJson.parseToJsonElement(VoiceWire.encodeConfig(offline)).jsonObject
        assertEquals("local_parakeet", encoded["dictationProvider"]?.jsonPrimitive?.content)
        assertEquals(true, encoded["localMacFallback"]?.jsonPrimitive?.boolean)
        assertEquals(false, encoded["polishEnabled"]?.jsonPrimitive?.boolean)

        val parsed =
            VoiceWire.parseConfig(
                """{"dictationProvider":"local_parakeet","localMacFallback":true,"polishEnabled":false}""",
                VoiceConfig(),
            )
        assertNotNull(parsed)
        assertEquals(VoiceEngineChoice.OFFLINE, parsed?.engine)
        assertEquals(false, parsed?.cleanupDictation)

        val interrupt = WireJson.parseToJsonElement(VoiceWire.encodeCallInterrupt("vduet-1")).jsonObject
        assertEquals("vduet-1", interrupt["sessionId"]?.jsonPrimitive?.content)
        assertEquals("barge_in", interrupt["phase"]?.jsonPrimitive?.content)
        assertNull(interrupt["action"])

        val muted =
            WireJson.parseToJsonElement(
                VoiceWire.encodeCallUpdate("vduet-1", VoiceCallPhase.MUTED, muted = true),
            ).jsonObject
        assertEquals("muted", muted["phase"]?.jsonPrimitive?.content)
        assertEquals(true, muted["muted"]?.jsonPrimitive?.boolean)
    }

    @Test
    fun `dictation result prefers polishedText falls back to rawText and formats real errors`() {
        val polished =
            VoiceWire.parseDictationTranscript(
                """{"sessionId":"vd-1","rawText":"um hello","polishedText":"Hello."}""",
            )
        assertEquals("Hello.", polished)

        val rawFallback =
            VoiceWire.parseDictationTranscript(
                """{"sessionId":"vd-1","rawText":"raw words","polishedText":"   "}""",
            )
        assertEquals("raw words", rawFallback)

        val empty = VoiceWire.parseDictationTranscript("""{"sessionId":"vd-1","rawText":"","polishedText":""}""")
        assertNull(empty)

        val realErr = IllegalStateException("Local Parakeet speech models are not installed on this host.")
        assertEquals(
            "Local Parakeet speech models are not installed on this host.",
            VoiceWire.formatRpcError(realErr, "fallback"),
        )
        val oldHost = IllegalStateException("unknown method voiceDictationStart")
        assertEquals(
            "Update your host to enable unified voice.",
            VoiceWire.formatRpcError(oldHost, "fallback"),
        )
    }

    @Test
    fun `perceptual voice level stays silent on silence and animates normal speech above floor`() {
        val silence = pcm16Constant(0, sampleCount = 1_600)
        assertEquals(0f, computeVoiceLevel(silence))

        val roomNoise = pcm16Constant(30, sampleCount = 1_600) // ~ -61 dBFS
        assertEquals(0f, computeVoiceLevel(roomNoise))

        val normalSpeech = pcm16Constant(1_050, sampleCount = 1_600) // ~ -30 dBFS
        val normalLevel = computeVoiceLevel(normalSpeech)
        assertTrue(normalLevel in 0.40f..0.60f, "expected normal speech level in 0.40..0.60, got $normalLevel")

        val loudSpeech = pcm16Constant(16_000, sampleCount = 1_600) // ~ -6 dBFS
        assertEquals(1f, computeVoiceLevel(loudSpeech))
    }

    @Test
    fun `dictation uploader preserves chunk order flushes before stop and delivers partials`() =
        runBlocking {
            val receivedSequences = mutableListOf<Long>()
            val partials = mutableListOf<String>()
            val uploader =
                VoiceDictationUploader(
                    scope = this,
                    ioDispatcher = Dispatchers.Default,
                    sessionId = "vd-9",
                    sendChunk = { json ->
                        val obj = WireJson.parseToJsonElement(json).jsonObject
                        val seq = obj["sequence"]!!.jsonPrimitive.long
                        receivedSequences += seq
                        if (seq == 2L) """{"partialText":"ship mobile dictation"}""" else "{}"
                    },
                    onPartial = { partials += it },
                )

            uploader.enqueue(VoiceAudioChunk(byteArrayOf(1, 2), 0.3f, sequence = 1L, isFinal = false))
            uploader.enqueue(VoiceAudioChunk(byteArrayOf(3, 4), 0.4f, sequence = 2L, isFinal = false))
            uploader.enqueue(VoiceAudioChunk(byteArrayOf(5, 6), 0.2f, sequence = 3L, isFinal = true))

            val uploadError = uploader.flushAndClose()
            assertNull(uploadError)
            assertEquals(listOf(1L, 2L, 3L), receivedSequences)
            assertEquals(listOf("ship mobile dictation"), partials)
        }

    @Test
    fun `dictation uploader records chunk failure instead of swallowing it`() =
        runBlocking {
            val uploader =
                VoiceDictationUploader(
                    scope = this,
                    ioDispatcher = Dispatchers.Default,
                    sessionId = "vd-err",
                    sendChunk = { throw IllegalStateException("invalid base64 audio chunk") },
                    onPartial = {},
                )

            uploader.enqueue(VoiceAudioChunk(byteArrayOf(1, 2), 0.3f, sequence = 1L, isFinal = true))
            val err = uploader.flushAndClose()
            assertNotNull(err)
            assertEquals("invalid base64 audio chunk", err?.message)
        }

    @Test
    fun `resolveDictationStop surfaces distinct stop failure modes instead of collapsing to disconnect`() {
        val transcript =
            resolveDictationStop(
                input =
                    DictationStopInput.Completed(
                        Result.success("""{"rawText":"um ship it","polishedText":"Ship it."}"""),
                    ),
                uploadError = null,
            )
        assertEquals(DictationStopOutcome.Transcript("Ship it."), transcript)

        val coreErr =
            resolveDictationStop(
                input =
                    DictationStopInput.Completed(
                        Result.failure(IllegalStateException("Parakeet models are not installed on this Mac.")),
                    ),
                uploadError = null,
            )
        assertEquals(
            DictationStopOutcome.Notice("Parakeet models are not installed on this Mac.", unsupportedRpc = false),
            coreErr,
        )

        val uploadErr =
            resolveDictationStop(
                input = DictationStopInput.Completed(Result.success("""{"rawText":"","polishedText":""}""")),
                uploadError = IllegalStateException("audioBase64 missing"),
            )
        assertEquals(DictationStopOutcome.Notice("audioBase64 missing", unsupportedRpc = false), uploadErr)

        val silence =
            resolveDictationStop(
                input = DictationStopInput.Completed(Result.success("""{"rawText":"","polishedText":""}""")),
                uploadError = null,
            )
        assertEquals(DictationStopOutcome.Notice("No speech detected.", unsupportedRpc = false), silence)

        assertEquals(
            DictationStopOutcome.Notice("Dictation stopped before recording started.", unsupportedRpc = false),
            resolveDictationStop(DictationStopInput.SessionNotReady, uploadError = null),
        )
        assertEquals(
            DictationStopOutcome.Notice(WATCH_ONLY_DICTATION_NOTICE, unsupportedRpc = false),
            resolveDictationStop(DictationStopInput.WatchOnly, uploadError = null),
        )
        assertEquals(
            DictationStopOutcome.Notice("Dictation session lost host context.", unsupportedRpc = false),
            resolveDictationStop(DictationStopInput.MissingCore, uploadError = null),
        )
        assertEquals(
            DictationStopOutcome.Notice("Host disconnected before dictation finished.", unsupportedRpc = false),
            resolveDictationStop(DictationStopInput.HostDisconnected, uploadError = null),
        )
    }

    private fun pcm16Constant(
        amplitude: Short,
        sampleCount: Int,
    ): ByteArray {
        val buf = ByteBuffer.allocate(sampleCount * 2).order(ByteOrder.LITTLE_ENDIAN)
        repeat(sampleCount) { buf.putShort(amplitude) }
        return buf.array()
    }
}
