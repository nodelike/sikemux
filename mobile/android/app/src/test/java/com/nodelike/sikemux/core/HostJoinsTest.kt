package com.nodelike.sikemux.core

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertInstanceOf
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class HostJoinsTest {
    private val validCore = "a1b2c3d4".repeat(8)

    @Test
    fun `parses custom scheme and https host pairing links`() {
        val direct =
            PairingLink.parse(
                "sikemux://pair/$validCore?name=Studio%20Mac&addr=192.168.1.42:9876",
            )
        val pair = assertInstanceOf(PairingLink.HostPair::class.java, direct)
        assertEquals(validCore, pair.core)
        assertEquals("Studio Mac", pair.name)
        assertEquals("192.168.1.42:9876", pair.address)

        val devJoin = PairingLink.parse("sikemux-dev://join?core=${validCore.uppercase()}&ticket=%7B%7D")
        val devPair = assertInstanceOf(PairingLink.HostPair::class.java, devJoin)
        assertEquals(validCore, devPair.core)
        assertEquals("{}", devPair.ticketJson)

        val httpsPairing = PairingLink.parse("https://sikemux.com/device/$validCore/pairing?name=Mini")
        val webPair = assertInstanceOf(PairingLink.HostPair::class.java, httpsPairing)
        assertEquals(validCore, webPair.core)
        assertEquals("Mini", webPair.name)
    }

    @Test
    fun `parses host sign-in and encrypted share links`() {
        val signIn = PairingLink.parse("sikemux://host-sign-in?code=bcdf-ghjk")
        val hostSignIn = assertInstanceOf(PairingLink.HostSignIn::class.java, signIn)
        assertEquals("BCDF-GHJK", hostSignIn.code)

        val share = PairingLink.parse("https://sikemux.com/share/shr_1234#secretFragmentKey")
        val shareLink = assertInstanceOf(PairingLink.ShareChat::class.java, share)
        assertEquals("shr_1234", shareLink.shareId)
        assertEquals("secretFragmentKey", shareLink.fragmentKey)
    }

    @Test
    fun `rejects invalid hosts schemes short keys and shares without fragment key`() {
        assertNull(PairingLink.parse(""))
        assertNull(PairingLink.parse("http://sikemux.com/pair/$validCore"))
        assertNull(PairingLink.parse("https://evil.example.com/pair/$validCore"))
        assertNull(PairingLink.parse("sikemux://pair/not-a-64-hex-key"))
        assertNull(PairingLink.parse("https://sikemux.com/share/shr_1234"))
    }

    @Test
    fun `maps host join refusal reasons to user-facing copy`() {
        val clock = HostJoins.refusalFailure("Studio Mac", "expired")
        assertTrue(clock.detail.contains("clock", ignoreCase = true))

        val revoked = HostJoins.refusalFailure("Studio Mac", "revoked")
        assertTrue(revoked.detail.contains("removed", ignoreCase = true))

        val unknown = HostJoins.refusalFailure("Studio Mac", "rate_limited")
        assertTrue(unknown.detail.contains("rate_limited"))
    }

    @Test
    fun `approval copy waits past the client dial timeout`() {
        assertTrue(HostJoins.ASKING_AFTER_MS > WAITS.STEP_TIMEOUT_SECONDS * 1_000L)
    }
}
