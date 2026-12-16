package com.nodelike.sikemux.share

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertInstanceOf
import org.junit.jupiter.api.Assertions.assertNotEquals
import org.junit.jupiter.api.Assertions.assertNotNull
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import java.util.Base64

class SharedChatLinkTest {
    private val validId = "AbCdEfGhIjKlMnOpQrStUv"
    private val validKeyBytes = ByteArray(32) { (it * 7 + 3).toByte() }
    private val validKey = Base64.getUrlEncoder().withoutPadding().encodeToString(validKeyBytes)

    @Test
    fun `parses valid links and rejects malformed ids or keys`() {
        val link = SharedChatLink.parse(validId, validKey)
        assertNotNull(link)
        assertEquals(validId, link!!.id)
        assertEquals(validKey, link.key)

        assertNull(SharedChatLink.parse("short", validKey))
        assertNull(SharedChatLink.parse(validId, null))
        assertNull(SharedChatLink.parse(validId, "too-short-key"))
        assertNull(SharedChatLink.parse("$validId!", validKey))
    }

    @Test
    fun `seals and opens AES-256-GCM payloads with AAD binding and deterministic viewerProof`() {
        val link = SharedChatLink.parse(validId, validKey)!!
        val payload = """{"kind":"snapshot","title":"Sprint review"}"""
        val sealed = link.seal(payload)
        assertNotNull(sealed)
        assertEquals(payload, link.open(sealed!!))

        // Different share ID fails AAD verification even with the same secret key
        val otherId = "ZyXwVuTsRqPoNmLkJiHgFe"
        val otherLink = SharedChatLink.parse(otherId, validKey)!!
        assertNull(otherLink.open(sealed))
        assertNotEquals(link.viewerProof, otherLink.viewerProof)

        // Tampered ciphertext fails GCM tag check
        val middle = sealed.length / 2
        val tampered = sealed.replaceRange(middle, middle + 1, if (sealed[middle] == 'A') "B" else "A")
        assertNull(link.open(tampered))

        // Deterministic HMAC-SHA256 viewerProof
        val sameLink = SharedChatLink.parse(validId, validKey)!!
        assertEquals(link.viewerProof, sameLink.viewerProof)
        assertTrue(link.viewerProof.length == 43)
    }

    @Test
    fun `decodes share server messages and encodes client frames`() {
        val challenge =
            assertInstanceOf(
                ShareServerMessage.Challenge::class.java,
                decodeShareServerMessage(
                    """{"type":"challenge","nonce":"abc","expiresAt":"2026-12-01T00:00:00Z"}""",
                ),
            )
        assertEquals("abc", challenge.value.nonce)
        assertInstanceOf(ShareServerMessage.Ping::class.java, decodeShareServerMessage("""{"type":"ping"}"""))

        val ready =
            assertInstanceOf(
                ShareServerMessage.Ready::class.java,
                decodeShareServerMessage("""{"type":"ready","heartbeatMs":15000,"hostOnline":true}"""),
            )
        assertEquals(15_000L, ready.value.heartbeatMs)
        assertEquals(true, ready.value.hostOnline)

        val frames =
            assertInstanceOf(
                ShareServerMessage.Frames::class.java,
                decodeShareServerMessage("""{"type":"frames","frames":[{"seq":1,"snapshot":true,"sealed":"abc"}]}"""),
            )
        assertEquals(1, frames.value.frames.size)
        assertEquals(1L, frames.value.frames[0].seq)
        assertTrue(frames.value.frames[0].snapshot)

        val ended =
            assertInstanceOf(
                ShareServerMessage.Ended::class.java,
                decodeShareServerMessage("""{"type":"ended","share":"$validId","reason":"expired"}"""),
            )
        assertEquals(ShareEndReason.Expired, ended.value.reason)

        val hello = ShareClientEncoder.hello(token = "tok", shareId = validId, proof = "prf", since = 4L)
        assertTrue(hello.contains(""""type":"hello""""))
        assertTrue(hello.contains(""""role":"viewer""""))
        assertTrue(hello.contains(""""since":4"""))
        assertEquals("""{"type":"pong"}""", ShareClientEncoder.PONG)
    }
}
