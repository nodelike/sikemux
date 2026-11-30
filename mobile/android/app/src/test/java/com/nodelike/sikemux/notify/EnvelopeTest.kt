package com.nodelike.sikemux.notify

import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.long
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertInstanceOf
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertSame
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import java.io.File
import java.util.Base64

class EnvelopeTest {
    private val vector = Json.parseToJsonElement(vectorFile().readText()).jsonObject
    private val host = vector.text("hostKey")
    private val phone = vector.text("phoneKey")
    private val keyId = vector.getValue("keyIdDecimal").jsonPrimitive.long
    private val key = unhex(vector.text("key"))
    private val blob = vector.text("blob")

    @Test
    fun opensTheVectorTheHostSealed() {
        val opened =
            assertInstanceOf(Opened.Read::class.java, Envelope.open(blob, phone, listOf(HostKey(host, keyId, key))))
        assertEquals(host, opened.host)
        assertEquals(vector.text("plaintext"), opened.plaintext)
        assertEquals(vector.text("aad"), String(Envelope.aad(host, phone, keyId)))
    }

    @Test
    fun readsTheCardInside() {
        val opened = Envelope.open(blob, phone, listOf(HostKey(host, keyId, key))) as Opened.Read
        val card = checkNotNull(parseCard(opened.plaintext, opened.host))
        val expected = vector.getValue("notification").jsonObject
        assertEquals(expected.text("collapseId"), card.collapseId)
        assertEquals(expected.text("url"), card.url)
        assertEquals(expected.text("detail"), card.detail)
        assertEquals(expected.text("allowOptionId"), card.allowOptionId)
        assertTrue(card.answerable)
        assertNull(parseCard(opened.plaintext, phone))
    }

    @Test
    fun aCardPastItsLifeHasNoTimeLeft() {
        val opened = Envelope.open(blob, phone, listOf(HostKey(host, keyId, key))) as Opened.Read
        val card = parseCard(opened.plaintext, opened.host)!!.copy(expiresAt = 10_000)
        assertEquals(4_000L, card.timeLeft(6_000))
        assertNull(card.timeLeft(10_000))
        assertNull(card.timeLeft(12_000))
    }

    @Test
    fun aPushForAnotherPhoneOrHostDoesNotOpen() {
        assertInstanceOf(Opened.Unreadable::class.java, Envelope.open(blob, host, listOf(HostKey(phone, keyId, key))))
        assertInstanceOf(
            Opened.Unreadable::class.java,
            Envelope.open(blob, phone, listOf(HostKey(host, keyId, ByteArray(32)))),
        )
    }

    @Test
    fun aPushUnderAKeyThePhoneLacksOrANewerVersionIsNotRead() {
        assertSame(Opened.NoKey, Envelope.open(blob, phone, listOf(HostKey(host, keyId + 1, key))))
        val newer = Base64.getDecoder().decode(blob).also { it[0] = 2 }
        val newerBlob = Base64.getEncoder().encodeToString(newer)
        assertSame(Opened.Unknown, Envelope.open(newerBlob, phone, listOf(HostKey(host, keyId, key))))
        assertSame(Opened.Unknown, Envelope.open("not base64!", phone, emptyList()))
    }

    private fun JsonObject.text(name: String) = getValue(name).jsonPrimitive.content

    private fun vectorFile(): File =
        generateSequence(File("").absoluteFile) { it.parentFile }
            .map { File(it, "server/protocol/vectors/push.json") }
            .firstOrNull(File::exists)
            ?: error("server/protocol/vectors/push.json is not above ${File("").absolutePath}")

    private fun unhex(text: String) =
        ByteArray(
            text.length / 2,
        ) { text.substring(it * 2, it * 2 + 2).toInt(16).toByte() }
}
