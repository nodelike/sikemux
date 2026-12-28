package com.nodelike.sikemux.core

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.runBlocking
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Protocol
import okhttp3.Response
import okhttp3.ResponseBody.Companion.toResponseBody
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertNotEquals
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import java.io.File
import java.nio.file.Files

class ServerIdAndInviteTest {
    @Test
    fun canonicalOriginNormalizesValidOriginsAndRejectsUnsafeInputs() {
        assertEquals(
            "https://sikemux.fernhill.example",
            ServerId.canonicalOrigin("HTTPS://SIKEMUX.FERNHILL.EXAMPLE:443/"),
        )
        assertEquals(
            "https://sikemux.fernhill.example:8443",
            ServerId.canonicalOrigin("https://sikemux.fernhill.example:8443/"),
        )
        assertEquals("http://localhost:8787", ServerId.canonicalOrigin("http://localhost:8787/"))
        assertEquals("http://127.0.0.1", ServerId.canonicalOrigin("http://127.0.0.1:80"))

        assertNull(ServerId.canonicalOrigin(""))
        assertNull(ServerId.canonicalOrigin("http://sikemux.fernhill.example"))
        assertNull(ServerId.canonicalOrigin("javascript:alert(1)"))
        assertNull(ServerId.canonicalOrigin("file:///etc/passwd"))
        assertNull(ServerId.canonicalOrigin("https://user:pass@sikemux.fernhill.example"))
        assertNull(ServerId.canonicalOrigin("https://@sikemux.fernhill.example"))
        assertNull(ServerId.canonicalOrigin("https://sikemux.fernhill.example/v1/auth"))
        assertNull(ServerId.canonicalOrigin("https://sikemux.fernhill.example///"))
        assertNull(ServerId.canonicalOrigin("https://sikemux.fernhill.example?foo=bar"))
        assertNull(ServerId.canonicalOrigin("https://sikemux.fernhill.example?"))
        assertNull(ServerId.canonicalOrigin("https://sikemux.fernhill.example#frag"))
        assertNull(ServerId.canonicalOrigin("https://sikemux.fernhill.example#"))
    }

    @Test
    fun fromOriginReturnsCloudForDefaultAndDeterministicHashForSelfHosted() {
        assertEquals(ServerId.CLOUD, ServerId.fromOrigin("https://api.sikemux.com"))
        assertEquals(ServerId.CLOUD, ServerId.fromOrigin("https://API.SIKEMUX.COM:443/"))
        assertEquals(
            ServerId.CLOUD,
            ServerId.fromOrigin("https://api-dev.sikemux.com", defaultCloudOrigin = "https://api-dev.sikemux.com"),
        )

        val fernhill = requireNotNull(ServerId.fromOrigin("https://sikemux.fernhill.example"))
        assertFalse(fernhill.isCloud)
        assertTrue(Regex("^srv_[0-9a-f]{16}$").matches(fernhill.value))
        assertEquals(fernhill, ServerId.fromOrigin("HTTPS://SIKEMUX.FERNHILL.EXAMPLE/"))
        assertNotEquals(fernhill, ServerId.fromOrigin("https://oakline.example"))
    }

    @Test
    fun serverInviteUriValidatesAndExtractsServerOrigin() {
        val invite =
            requireNotNull(
                ServerInviteUri.parse(
                    "sikemux://server?url=https%3A%2F%2Fsikemux.fernhill.example%2F&name=Fernhill%20Workspace",
                ),
            )
        assertEquals("https://sikemux.fernhill.example", invite.origin)
        assertEquals("Fernhill Workspace", invite.suggestedName)
        assertFalse(invite.serverId.isCloud)

        val devInvite =
            requireNotNull(ServerInviteUri.parse("sikemux-dev://server?url=http%3A%2F%2F127.0.0.1%3A8787"))
        assertEquals("http://127.0.0.1:8787", devInvite.origin)

        assertNull(ServerInviteUri.parse("sikemux://server?url=javascript%3Aalert(1)"))
        assertNull(ServerInviteUri.parse("sikemux://server?url=file%3A%2F%2F%2Ftmp%2Fx"))
        assertNull(ServerInviteUri.parse("sikemux://server?url=http%3A%2F%2Fsikemux.fernhill.example"))
        assertNull(ServerInviteUri.parse("https://sikemux.fernhill.example"))
        assertNull(ServerInviteUri.parse("sikemux://server"))

        val parsedLink = PairingLink.parse("sikemux://server?url=https%3A%2F%2Fsikemux.fernhill.example")
        assertTrue(parsedLink is PairingLink.Server)
        assertEquals("https://sikemux.fernhill.example", (parsedLink as PairingLink.Server).invite.origin)

        assertEquals(
            "https://sikemux.fernhill.example",
            ServerInviteUri.extractServerOrigin("server=https%3A%2F%2Fsikemux.fernhill.example%2F"),
        )
        assertNull(ServerInviteUri.extractServerOrigin("server=http%3A%2F%2Fsikemux.fernhill.example"))
    }

    @Test
    fun orgJoinUriValidatesTokenAndServerOriginStrictly() {
        val token = "A".repeat(43)
        val swishxId = requireNotNull(ServerId.fromOrigin("https://api.sikemux.swishx.com"))

        val cloudInvite = OrgJoinInvite(token = token, serverOrigin = null, serverId = ServerId.CLOUD)
        assertEquals(
            OrgJoinParseResult.Valid(cloudInvite),
            OrgJoinUri.parse("sikemux://join#$token"),
        )
        assertEquals(ServerId.CLOUD_ORIGIN, cloudInvite.rpcServerOrigin())
        assertEquals(
            OrgJoinParseResult.Valid(cloudInvite),
            OrgJoinUri.parse("sikemux://join?server=https%3A%2F%2Fapi.sikemux.com%2F#$token"),
        )
        val swishxInvite =
            OrgJoinInvite(
                token = token,
                serverOrigin = "https://api.sikemux.swishx.com",
                serverId = swishxId,
            )
        assertEquals(
            OrgJoinParseResult.Valid(swishxInvite),
            OrgJoinUri.parse("sikemux://join?server=https%3A%2F%2Fapi.sikemux.swishx.com%2F#$token"),
        )
        assertEquals("https://api.sikemux.swishx.com", swishxInvite.rpcServerOrigin())
        val loopbackId = requireNotNull(ServerId.fromOrigin("http://localhost:8787"))
        assertEquals(
            OrgJoinParseResult.Valid(
                OrgJoinInvite(
                    token = token,
                    serverOrigin = "http://localhost:8787",
                    serverId = loopbackId,
                ),
            ),
            OrgJoinUri.parse("sikemux-dev://join?server=http%3A%2F%2Flocalhost%3A8787&token=$token"),
        )

        assertEquals(
            OrgJoinParseResult.InvalidServer,
            OrgJoinUri.parse("sikemux://join?server=http%3A%2F%2Fapi.sikemux.swishx.com#$token"),
        )
        assertEquals(
            OrgJoinParseResult.InvalidServer,
            OrgJoinUri.parse("sikemux://join?server=javascript%3Aalert(1)#$token"),
        )
        assertEquals(
            OrgJoinParseResult.InvalidServer,
            OrgJoinUri.parse("sikemux://join?server=https%3A%2F%2Fu%3Ap%40api.sikemux.swishx.com#$token"),
        )
        assertEquals(
            OrgJoinParseResult.InvalidServer,
            OrgJoinUri.parse("sikemux://join?server=https%3A%2F%2Fapi.sikemux.swishx.com%2Fevil#$token"),
        )
        assertEquals(
            OrgJoinParseResult.InvalidServer,
            OrgJoinUri.parse("sikemux://join?server=#$token"),
        )
        assertEquals(
            OrgJoinParseResult.InvalidServer,
            OrgJoinUri.parse("sikemux://join?server=https%3A%2F%2Fa.example&server=https%3A%2F%2Fb.example#$token"),
        )
        assertEquals(
            OrgJoinParseResult.InvalidToken,
            OrgJoinUri.parse("sikemux://join?server=https%3A%2F%2Fapi.sikemux.swishx.com#short"),
        )
        assertEquals(
            OrgJoinParseResult.InvalidToken,
            OrgJoinUri.parse("sikemux://join#%20$token"),
        )
        assertEquals(
            OrgJoinParseResult.InvalidToken,
            OrgJoinUri.parse("sikemux://join?token=$token%20"),
        )
        assertNull(OrgJoinUri.parse("sikemux://servers"))
    }

    @Test
    fun nonCloudRelayDirectoryNeverFallsBackToCloudRelay() =
        runBlocking {
            val scope = CoroutineScope(SupervisorJob())
            val tempDir = Files.createTempDirectory("sikemux-relay-test").toFile()
            try {
                val customId = requireNotNull(ServerId.fromOrigin("https://sikemux.fernhill.example"))
                val failingHttp =
                    OkHttpClient
                        .Builder()
                        .addInterceptor { chain ->
                            Response
                                .Builder()
                                .request(chain.request())
                                .protocol(Protocol.HTTP_1_1)
                                .code(503)
                                .message("Unavailable")
                                .body("{}".toResponseBody("application/json".toMediaType()))
                                .build()
                        }.build()

                val customRelay =
                    RelayDirectory(
                        storageFile = File(tempDir, "relays-custom.json"),
                        scope = scope,
                        httpClient = failingHttp,
                        apiBaseUrl = { "https://sikemux.fernhill.example" },
                        serverId = customId,
                        allowCloudFallback = false,
                    )
                assertTrue(customRelay.relays().isEmpty())
                assertFalse(customRelay.relays().any { it.url.contains("relay.sikemux.com") })

                customRelay.seedFromAuthConfig(
                    WireNetwork(
                        relays = listOf(Relay(url = "https://relay.fernhill.example", region = "blr")),
                    ),
                )
                assertEquals(listOf("https://relay.fernhill.example"), customRelay.relays().map { it.url })

                customRelay.clearCache()
                assertTrue(customRelay.relays().isEmpty())
                assertFalse(customRelay.relays().any { it.url.contains("relay.sikemux.com") })

                val cloudRelay =
                    RelayDirectory(
                        storageFile = File(tempDir, "relays-cloud.json"),
                        scope = scope,
                        httpClient = failingHttp,
                        apiBaseUrl = { ServerId.CLOUD_ORIGIN },
                        serverId = ServerId.CLOUD,
                        allowCloudFallback = true,
                    )
                assertTrue(cloudRelay.relays().isNotEmpty())
                assertTrue(cloudRelay.relays().any { it.url.contains("relay.sikemux.com") })
            } finally {
                scope.cancel()
                tempDir.deleteRecursively()
            }
        }
}
