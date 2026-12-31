package com.nodelike.sikemux.core

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertInstanceOf
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Test

class PairingLinkTest {
    private val validCore = "a1b2c3d4".repeat(8)

    @Test
    fun `parses self-hosted enterprise https pairing host-sign-in share and server links`() {
        val pair =
            assertInstanceOf(
                PairingLink.HostPair::class.java,
                PairingLink.parse("https://sikemux.acme.example/pair/$validCore?name=Build%20Box"),
            )
        assertEquals(validCore, pair.core)
        assertEquals("Build Box", pair.name)
        assertEquals("https://sikemux.acme.example", pair.serverOrigin)

        val join =
            assertInstanceOf(
                PairingLink.HostPair::class.java,
                PairingLink.parse("https://sikemux.acme.example:8443/join?core=${validCore.uppercase()}"),
            )
        assertEquals(validCore, join.core)
        assertEquals("https://sikemux.acme.example:8443", join.serverOrigin)

        val devicePairing =
            assertInstanceOf(
                PairingLink.HostPair::class.java,
                PairingLink.parse(
                    "https://app.acme.example/device/$validCore/pairing" +
                        "?server=https%3A%2F%2Fapi.acme.example",
                ),
            )
        assertEquals("https://api.acme.example", devicePairing.serverOrigin)

        val hostSignIn =
            assertInstanceOf(
                PairingLink.HostSignIn::class.java,
                PairingLink.parse("https://sikemux.acme.example/host-sign-in?code=bcdf-ghjk"),
            )
        assertEquals("BCDF-GHJK", hostSignIn.code)
        assertEquals("https://sikemux.acme.example", hostSignIn.serverOrigin)

        val shortShare =
            assertInstanceOf(
                PairingLink.ShareChat::class.java,
                PairingLink.parse("https://sikemux.acme.example/s/shr_ee1#fragSecret"),
            )
        assertEquals("shr_ee1", shortShare.shareId)
        assertEquals("fragSecret", shortShare.fragmentKey)
        assertEquals("https://sikemux.acme.example", shortShare.serverOrigin)

        val serverInvite =
            assertInstanceOf(
                PairingLink.Server::class.java,
                PairingLink.parse("https://sikemux.acme.example/server?name=Acme"),
            )
        assertEquals("https://sikemux.acme.example", serverInvite.invite.origin)
        assertEquals("Acme", serverInvite.invite.suggestedName)
    }

    @Test
    fun `preserves explicit cloud web origin and keeps null when custom link omits server`() {
        val cloudPair =
            assertInstanceOf(
                PairingLink.HostPair::class.java,
                PairingLink.parse("https://app.sikemux.com/pair/$validCore"),
            )
        assertEquals("https://app.sikemux.com", cloudPair.serverOrigin)

        val cloudHostSignIn =
            assertInstanceOf(
                PairingLink.HostSignIn::class.java,
                PairingLink.parse("https://app.sikemux.com/host-sign-in?code=abcd-1234"),
            )
        assertEquals("ABCD-1234", cloudHostSignIn.code)
        assertEquals("https://app.sikemux.com", cloudHostSignIn.serverOrigin)

        val cloudShare =
            assertInstanceOf(
                PairingLink.ShareChat::class.java,
                PairingLink.parse("https://www.sikemux.com/share/shr_cloud#key123"),
            )
        assertEquals("https://www.sikemux.com", cloudShare.serverOrigin)

        val customWithoutServer =
            assertInstanceOf(
                PairingLink.HostSignIn::class.java,
                PairingLink.parse("sikemux://host-sign-in?code=abcd-1234"),
            )
        assertNull(customWithoutServer.serverOrigin)

        val customWithCloudServer =
            assertInstanceOf(
                PairingLink.HostSignIn::class.java,
                PairingLink.parse(
                    "sikemux://host-sign-in?code=abcd-1234&server=https%3A%2F%2Fapp.sikemux.com",
                ),
            )
        assertEquals("https://app.sikemux.com", customWithCloudServer.serverOrigin)

        val customWithServer =
            assertInstanceOf(
                PairingLink.HostSignIn::class.java,
                PairingLink.parse(
                    "sikemux://host-sign-in?code=abcd-1234&server=https%3A%2F%2Fapi.acme.example",
                ),
            )
        assertEquals("https://api.acme.example", customWithServer.serverOrigin)
    }

    @Test
    fun `rejects http userinfo traversal port zero invalid server param and malformed links`() {
        assertNull(PairingLink.parse("http://sikemux.acme.example/pair/$validCore"))
        assertNull(PairingLink.parse("http://sikemux.acme.example/host-sign-in?code=ABCD"))
        assertNull(PairingLink.parse("https://user:pass@sikemux.acme.example/pair/$validCore"))
        assertNull(PairingLink.parse("https://sikemux.acme.example:0/pair/$validCore"))
        assertNull(PairingLink.parse("https://sikemux.acme.example:0/host-sign-in?code=ABCD-1234"))
        assertNull(PairingLink.parse("https://sikemux.acme.example//pair/$validCore"))
        assertNull(PairingLink.parse("https://sikemux.acme.example/pair/../$validCore"))
        assertNull(PairingLink.parse("https://sikemux.acme.example/pair/%2e%2e/$validCore"))
        assertNull(PairingLink.parse("https://sikemux.acme.example/s/%2e#key"))
        assertNull(PairingLink.parse("https://sikemux.acme.example/pair/$validCore/extra"))
        assertNull(PairingLink.parse("https://sikemux.acme.example/unknown/$validCore"))
        assertNull(PairingLink.parse("https://sikemux.acme.example/s/shr_ee1"))
        assertNull(PairingLink.parse("https://sikemux.acme.example/host-sign-in?code=bad%20code"))
        assertNull(
            PairingLink.parse(
                "https://sikemux.acme.example/host-sign-in?server=http%3A%2F%2Fevil.example",
            ),
        )
        assertNull(
            PairingLink.parse(
                "https://sikemux.acme.example/host-sign-in" +
                    "?server=https%3A%2F%2Fa.example&server=https%3A%2F%2Fb.example",
            ),
        )
        assertNull(PairingLink.parse("https://app.sikemux.com/server"))
        assertNull(PairingLink.parse("sikemux://host-sign-in?server=http%3A%2F%2Fevil.example"))
    }
}
