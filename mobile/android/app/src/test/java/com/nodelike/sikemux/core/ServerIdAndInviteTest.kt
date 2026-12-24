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
        assertEquals("https://sikemux.swishx.com", ServerId.canonicalOrigin("HTTPS://SIKEMUX.SWISHX.COM:443/"))
        assertEquals("https://sikemux.swishx.com:8443", ServerId.canonicalOrigin("https://sikemux.swishx.com:8443/"))
        assertEquals("http://localhost:8787", ServerId.canonicalOrigin("http://localhost:8787/"))
        assertEquals("http://127.0.0.1", ServerId.canonicalOrigin("http://127.0.0.1:80"))

        assertNull(ServerId.canonicalOrigin(""))
        assertNull(ServerId.canonicalOrigin("http://sikemux.swishx.com"))
        assertNull(ServerId.canonicalOrigin("javascript:alert(1)"))
        assertNull(ServerId.canonicalOrigin("file:///etc/passwd"))
        assertNull(ServerId.canonicalOrigin("https://user:pass@sikemux.swishx.com"))
        assertNull(ServerId.canonicalOrigin("https://sikemux.swishx.com/v1/auth"))
        assertNull(ServerId.canonicalOrigin("https://sikemux.swishx.com?foo=bar"))
        assertNull(ServerId.canonicalOrigin("https://sikemux.swishx.com#frag"))
    }

    @Test
    fun fromOriginReturnsCloudForDefaultAndDeterministicHashForSelfHosted() {
        assertEquals(ServerId.CLOUD, ServerId.fromOrigin("https://api.sikemux.com"))
        assertEquals(ServerId.CLOUD, ServerId.fromOrigin("https://API.SIKEMUX.COM:443/"))
        assertEquals(
            ServerId.CLOUD,
            ServerId.fromOrigin("https://api-dev.sikemux.com", defaultCloudOrigin = "https://api-dev.sikemux.com"),
        )

        val swishx = requireNotNull(ServerId.fromOrigin("https://sikemux.swishx.com"))
        assertFalse(swishx.isCloud)
        assertTrue(Regex("^srv_[0-9a-f]{16}$").matches(swishx.value))
        assertEquals(swishx, ServerId.fromOrigin("HTTPS://SIKEMUX.SWISHX.COM/"))
        assertNotEquals(swishx, ServerId.fromOrigin("https://other.example.com"))
    }

    @Test
    fun serverInviteUriValidatesAndExtractsServerOrigin() {
        val invite =
            requireNotNull(
                ServerInviteUri.parse(
                    "sikemux://server?url=https%3A%2F%2Fsikemux.swishx.com%2F&name=SwishX%20Workspace",
                ),
            )
        assertEquals("https://sikemux.swishx.com", invite.origin)
        assertEquals("SwishX Workspace", invite.suggestedName)
        assertFalse(invite.serverId.isCloud)

        val devInvite =
            requireNotNull(ServerInviteUri.parse("sikemux-dev://server?url=http%3A%2F%2F127.0.0.1%3A8787"))
        assertEquals("http://127.0.0.1:8787", devInvite.origin)

        assertNull(ServerInviteUri.parse("sikemux://server?url=javascript%3Aalert(1)"))
        assertNull(ServerInviteUri.parse("sikemux://server?url=file%3A%2F%2F%2Ftmp%2Fx"))
        assertNull(ServerInviteUri.parse("sikemux://server?url=http%3A%2F%2Fsikemux.swishx.com"))
        assertNull(ServerInviteUri.parse("https://sikemux.swishx.com"))
        assertNull(ServerInviteUri.parse("sikemux://server"))

        val parsedLink = PairingLink.parse("sikemux://server?url=https%3A%2F%2Fsikemux.swishx.com")
        assertTrue(parsedLink is PairingLink.Server)
        assertEquals("https://sikemux.swishx.com", (parsedLink as PairingLink.Server).invite.origin)

        assertEquals(
            "https://sikemux.swishx.com",
            ServerInviteUri.extractServerOrigin("server=https%3A%2F%2Fsikemux.swishx.com%2F"),
        )
        assertNull(ServerInviteUri.extractServerOrigin("server=http%3A%2F%2Fsikemux.swishx.com"))
    }

    @Test
    fun nonCloudRelayDirectoryNeverFallsBackToCloudRelay() =
        runBlocking {
            val scope = CoroutineScope(SupervisorJob())
            val tempDir = Files.createTempDirectory("sikemux-relay-test").toFile()
            try {
                val customId = requireNotNull(ServerId.fromOrigin("https://sikemux.swishx.com"))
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
                        apiBaseUrl = { "https://sikemux.swishx.com" },
                        serverId = customId,
                        allowCloudFallback = false,
                    )
                assertTrue(customRelay.relays().isEmpty())
                assertFalse(customRelay.relays().any { it.url.contains("relay.sikemux.com") })

                customRelay.seedFromAuthConfig(
                    WireNetwork(
                        relays = listOf(Relay(url = "https://relay.swishx.internal", region = "blr")),
                    ),
                )
                assertEquals(listOf("https://relay.swishx.internal"), customRelay.relays().map { it.url })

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
