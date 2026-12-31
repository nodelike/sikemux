package com.nodelike.sikemux.app

import com.nodelike.sikemux.core.OrgJoinInvite
import com.nodelike.sikemux.core.OrgJoinParseResult
import com.nodelike.sikemux.core.ServerId
import com.nodelike.sikemux.core.ServerInvite
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertInstanceOf
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Test

class DeepLinkParserTest {
    private val validToken = "AbCdEf0123456789_-AbCdEf0123456789_-AbCdEf0"
    private val validCore = "a1b2c3d4".repeat(8)

    @Test
    fun `parses cloud https deep links preserving explicit cloud origin`() {
        assertEquals(
            DeepLinkTarget.OpenRoute(
                Route.ShareChat(
                    shareId = "shr_cloud1",
                    key = "fragKey99",
                    serverOrigin = "https://app.sikemux.com",
                ),
            ),
            DeepLinkParser.parse("https://app.sikemux.com/s/shr_cloud1#fragKey99"),
        )
        assertEquals(
            DeepLinkTarget.OpenRoute(
                Route.ShareChat(
                    shareId = "shr_cloud2",
                    key = "fragKey88",
                    serverOrigin = "https://app.sikemux.com",
                ),
            ),
            DeepLinkParser.parse("https://app.sikemux.com/share/shr_cloud2#fragKey88"),
        )
        assertEquals(
            DeepLinkTarget.JoinOrg(
                OrgJoinParseResult.Valid(
                    OrgJoinInvite(token = validToken, serverOrigin = null, serverId = ServerId.CLOUD),
                ),
            ),
            DeepLinkParser.parse("https://app.sikemux.com/join#$validToken"),
        )
        assertEquals(
            DeepLinkTarget.OpenRoute(
                Route.HostSignIn(code = "BCDF-GHJK", serverOrigin = "https://app.sikemux.com"),
            ),
            DeepLinkParser.parse("https://app.sikemux.com/host-sign-in?code=BCDF-GHJK"),
        )
        val acmeOrigin = "https://sikemux.acme.example"
        assertEquals(
            DeepLinkTarget.OpenServerInvite(
                ServerInvite(
                    origin = acmeOrigin,
                    serverId = requireNotNull(ServerId.fromOrigin(acmeOrigin)),
                    suggestedName = "Acme",
                ),
            ),
            DeepLinkParser.parse(
                "https://app.sikemux.com/server?url=https%3A%2F%2Fsikemux.acme.example&name=Acme",
            ),
        )
    }

    @Test
    fun `parses self-hosted enterprise https deep links and extracts server origin`() {
        val acmeOrigin = "https://sikemux.acme.example"
        val acmePortOrigin = "https://sikemux.acme.example:8443"
        assertEquals(
            DeepLinkTarget.OpenRoute(
                Route.ShareChat(
                    shareId = "shr_ee42",
                    key = "secretKey",
                    serverOrigin = acmeOrigin,
                ),
            ),
            DeepLinkParser.parse("$acmeOrigin/s/shr_ee42#secretKey"),
        )
        assertEquals(
            DeepLinkTarget.OpenRoute(
                Route.ShareChat(
                    shareId = "shr_ee43",
                    key = "secretKey2",
                    serverOrigin = acmeOrigin,
                ),
            ),
            DeepLinkParser.parse("$acmeOrigin/share/shr_ee43#secretKey2"),
        )
        assertEquals(
            DeepLinkTarget.JoinOrg(
                OrgJoinParseResult.Valid(
                    OrgJoinInvite(
                        token = validToken,
                        serverOrigin = acmePortOrigin,
                        serverId = requireNotNull(ServerId.fromOrigin(acmePortOrigin)),
                    ),
                ),
            ),
            DeepLinkParser.parse("$acmePortOrigin/join#$validToken"),
        )
        assertEquals(
            DeepLinkTarget.JoinOrg(
                OrgJoinParseResult.Valid(
                    OrgJoinInvite(
                        token = validToken,
                        serverOrigin = acmeOrigin,
                        serverId = requireNotNull(ServerId.fromOrigin(acmeOrigin)),
                    ),
                ),
            ),
            DeepLinkParser.parse("$acmeOrigin/join?token=$validToken"),
        )
        assertEquals(
            DeepLinkTarget.OpenRoute(
                Route.HostSignIn(
                    code = "WXYZ-1234",
                    serverOrigin = acmeOrigin,
                ),
            ),
            DeepLinkParser.parse("$acmeOrigin/host-sign-in?code=WXYZ-1234"),
        )
        assertEquals(
            DeepLinkTarget.OpenRoute(
                Route.HostSignIn(
                    code = null,
                    serverOrigin = "https://api.acme.example",
                ),
            ),
            DeepLinkParser.parse(
                "https://app.acme.example/host-sign-in?server=https%3A%2F%2Fapi.acme.example",
            ),
        )
        assertEquals(
            DeepLinkTarget.OpenServerInvite(
                ServerInvite(
                    origin = acmeOrigin,
                    serverId = requireNotNull(ServerId.fromOrigin(acmeOrigin)),
                    suggestedName = "Acme Engineering",
                ),
            ),
            DeepLinkParser.parse("$acmeOrigin/server?name=Acme%20Engineering"),
        )
    }

    @Test
    fun `preserves custom scheme links with optional server origin`() {
        val apiOrigin = "https://api.acme.example"
        assertEquals(
            DeepLinkTarget.OpenRoute(
                route = Route.Chat(core = validCore, agentId = "chief"),
                selectCore = validCore,
            ),
            DeepLinkParser.parse("sikemux://device/$validCore/chat/chief"),
        )
        assertEquals(
            DeepLinkTarget.OpenRoute(Route.HostSignIn(code = "ABCD-EFGH", serverOrigin = null)),
            DeepLinkParser.parse("sikemux://host-sign-in?code=ABCD-EFGH"),
        )
        assertEquals(
            DeepLinkTarget.OpenRoute(
                Route.HostSignIn(code = "ABCD-EFGH", serverOrigin = "https://app.sikemux.com"),
            ),
            DeepLinkParser.parse(
                "sikemux://host-sign-in?code=ABCD-EFGH&server=https%3A%2F%2Fapp.sikemux.com",
            ),
        )
        assertEquals(
            DeepLinkTarget.OpenRoute(Route.HostSignIn(code = "ABCD-EFGH", serverOrigin = apiOrigin)),
            DeepLinkParser.parse(
                "sikemux://host-sign-in?code=ABCD-EFGH&server=https%3A%2F%2Fapi.acme.example",
            ),
        )
        assertEquals(
            DeepLinkTarget.OpenRoute(Route.ShareChat(shareId = "shr_9", key = "k123", serverOrigin = apiOrigin)),
            DeepLinkParser.parse(
                "sikemux-dev://share/shr_9?server=https%3A%2F%2Fapi.acme.example#k123",
            ),
        )
        assertEquals(
            DeepLinkTarget.JoinOrg(
                OrgJoinParseResult.Valid(
                    OrgJoinInvite(
                        token = validToken,
                        serverOrigin = apiOrigin,
                        serverId = requireNotNull(ServerId.fromOrigin(apiOrigin)),
                    ),
                ),
            ),
            DeepLinkParser.parse(
                "sikemux://join?server=https%3A%2F%2Fapi.acme.example#$validToken",
            ),
        )
        assertEquals(
            DeepLinkTarget.OpenServerInvite(
                ServerInvite(
                    origin = apiOrigin,
                    serverId = requireNotNull(ServerId.fromOrigin(apiOrigin)),
                    suggestedName = "Acme",
                ),
            ),
            DeepLinkParser.parse(
                "sikemux://server?url=https%3A%2F%2Fapi.acme.example&name=Acme",
            ),
        )
    }

    @Test
    fun `rejects http userinfo bad paths malformed server params and unsafe chars`() {
        assertNull(DeepLinkParser.parse(""))
        assertNull(DeepLinkParser.parse("http://sikemux.acme.example/s/shr_1#key"))
        assertNull(DeepLinkParser.parse("http://sikemux.acme.example/join#$validToken"))
        assertNull(DeepLinkParser.parse("http://sikemux.acme.example/host-sign-in?code=ABCD"))
        assertNull(DeepLinkParser.parse("http://sikemux.acme.example/server"))
        assertNull(DeepLinkParser.parse("https://user:pass@sikemux.acme.example/host-sign-in"))
        assertNull(DeepLinkParser.parse("https://sikemux.acme.example//host-sign-in"))
        assertNull(DeepLinkParser.parse("https://sikemux.acme.example/s/../host-sign-in"))
        assertNull(DeepLinkParser.parse("https://sikemux.acme.example/s/shr_1/extra#key"))
        assertNull(DeepLinkParser.parse("https://sikemux.acme.example/unknown/path"))
        assertNull(DeepLinkParser.parse("https://app.sikemux.com/server"))
        assertNull(
            DeepLinkParser.parse("https://sikemux.acme.example/server?url=http%3A%2F%2Fevil.example"),
        )
        assertNull(
            DeepLinkParser.parse(
                "https://sikemux.acme.example/host-sign-in?server=http%3A%2F%2Fevil.example",
            ),
        )
        assertNull(
            DeepLinkParser.parse(
                "https://sikemux.acme.example/host-sign-in" +
                    "?server=https%3A%2F%2Fa.example&server=https%3A%2F%2Fb.example",
            ),
        )
        assertNull(DeepLinkParser.parse("https://sikemux.acme.example/host-sign-in?code=bad%0Acode"))
        assertNull(DeepLinkParser.parse("https://sikemux.acme.example/s/shr%2F1#key"))
        assertNull(DeepLinkParser.parse("https://sikemux.acme.example/s/%2e%2e#key"))
        assertNull(DeepLinkParser.parse("https://sikemux.acme.example/%2e/host-sign-in"))
        assertNull(DeepLinkParser.parse("https://sikemux.acme.example:0/host-sign-in?code=ABCD-EFGH"))
        assertNull(DeepLinkParser.parse("sikemux://host-sign-in?server=http%3A%2F%2Fevil.example"))
        assertNull(
            DeepLinkParser.parse(
                "sikemux://host-sign-in?server=https%3A%2F%2Fsikemux.acme.example%3A0",
            ),
        )
        assertNull(DeepLinkParser.parse("sikemux://host-sign-in?code=bad%0Acode"))
        assertNull(DeepLinkParser.parse("sikemux://host-sign-in?code=NOT-A-VALID-CODE"))
        assertNull(DeepLinkParser.parse("sikemux://host-sign-in/extra?code=ABCD-EFGH"))
        assertNull(DeepLinkParser.parse("sikemux://share/shr_1#bad%0Akey"))
        assertNull(DeepLinkParser.parse("sikemux://share/shr_1/extra#key"))

        val invalidServerJoin =
            assertInstanceOf(
                DeepLinkTarget.JoinOrg::class.java,
                DeepLinkParser.parse(
                    "https://sikemux.acme.example/join?server=http%3A%2F%2Fevil.example#$validToken",
                ),
            )
        assertEquals(OrgJoinParseResult.InvalidServer, invalidServerJoin.result)

        val invalidTokenJoin =
            assertInstanceOf(
                DeepLinkTarget.JoinOrg::class.java,
                DeepLinkParser.parse("https://sikemux.acme.example/join#too-short"),
            )
        assertEquals(OrgJoinParseResult.InvalidToken, invalidTokenJoin.result)
    }
}
