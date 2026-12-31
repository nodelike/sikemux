package com.nodelike.sikemux.auth

import com.nodelike.sikemux.app.resolveHostSignInPlane
import com.nodelike.sikemux.app.unregisteredServerProblem
import com.nodelike.sikemux.core.AuthMode
import com.nodelike.sikemux.core.KeyValueVault
import com.nodelike.sikemux.core.OidcAuthConfig
import com.nodelike.sikemux.core.OidcProviderKind
import com.nodelike.sikemux.core.ServerId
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
import org.junit.jupiter.api.Assertions.assertInstanceOf
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertThrows
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import java.nio.file.Files
import java.util.Base64
import java.util.concurrent.atomic.AtomicInteger

class HostSignInRoutingTest {
    private class MemoryVault : KeyValueVault {
        private val entries = mutableMapOf<String, String>()

        override fun read(key: String): String? = entries[key]

        override fun write(
            key: String,
            value: String,
        ) {
            entries[key] = value
        }

        override fun delete(key: String) {
            entries.remove(key)
        }
    }

    private class MemorySecrets : SecretStore {
        val values = mutableMapOf<String, String>()

        override fun read(name: String): String? = values[name]

        override fun write(
            name: String,
            value: String?,
        ) {
            if (value == null) values.remove(name) else values[name] = value
        }
    }

    private class StubSigner(
        override val key: String,
    ) : DeviceSigner {
        override val name: String = "Pixel Test"
        override val installationId: String = "a".repeat(64)

        override suspend fun replacedKeys(): List<String> = emptyList()

        override suspend fun clearReplacedKeys(keys: List<String>) = Unit

        override suspend fun signRegistration(
            nonce: String,
            userId: String,
        ): String = "b".repeat(128)

        override suspend fun signLive(nonce: String): String = "c".repeat(128)

        override suspend fun rotate() = Unit
    }

    private class StubCleanup : SignedOutCleanup {
        override suspend fun forgetAccountData() = Unit
    }

    @Test
    fun `resolves host sign-in plane by apiOrigin appOrigin cloud web origin and active fallback`() =
        runBlocking {
            val scope = CoroutineScope(SupervisorJob())
            val tempDir = Files.createTempDirectory("sikemux-host-signin-plane").toFile()
            try {
                val fernhillConfig =
                    """
                    {
                      "serverName": "Fernhill",
                      "provider": "oidc",
                      "authMode": "oidc",
                      "apiOrigin": "https://api.fernhill.example",
                      "appOrigin": "https://app.fernhill.example",
                      "oidc": {
                        "providerKind": "microsoft",
                        "label": "Microsoft Entra ID",
                        "authorizeUrl": "https://api.fernhill.example/v1/auth/oidc/start",
                        "mobileExchangeUrl": "https://api.fernhill.example/v1/auth/oidc/mobile/exchange",
                        "refreshUrl": "https://api.fernhill.example/v1/auth/oidc/refresh",
                        "logoutUrl": "https://api.fernhill.example/v1/auth/oidc/logout"
                      }
                    }
                    """.trimIndent()
                val portConfig =
                    """
                    {
                      "serverName": "Acme Port",
                      "provider": "oidc",
                      "authMode": "oidc",
                      "apiOrigin": "https://sikemux.acme.example:8443",
                      "oidc": {
                        "providerKind": "generic",
                        "label": "SSO",
                        "authorizeUrl": "https://sikemux.acme.example:8443/v1/auth/oidc/start",
                        "mobileExchangeUrl": "https://sikemux.acme.example:8443/v1/auth/oidc/mobile/exchange"
                      }
                    }
                    """.trimIndent()
                val http =
                    OkHttpClient
                        .Builder()
                        .addInterceptor { chain ->
                            val req = chain.request()
                            val body =
                                when (req.url.host) {
                                    "api.fernhill.example" -> fernhillConfig
                                    "sikemux.acme.example" -> portConfig
                                    else -> """{"devices":[]}"""
                                }
                            Response
                                .Builder()
                                .request(req)
                                .protocol(Protocol.HTTP_1_1)
                                .code(200)
                                .message("OK")
                                .body(body.toResponseBody("application/json".toMediaType()))
                                .build()
                        }.build()
                val cloudClerkKey =
                    "pk_test_" + Base64.getEncoder().encodeToString("clerk.example.test$".toByteArray())
                val registry =
                    ServerRegistry(
                        storageDir = tempDir,
                        vault = MemoryVault(),
                        secrets = MemorySecrets(),
                        httpClient = http,
                        scope = scope,
                        defaultDeviceName = { "Pixel Test" },
                        installationIdProvider = { "a".repeat(64) },
                        signerFactory = { StubSigner("1".repeat(64)) },
                        cloudOrigin = ServerId.CLOUD_ORIGIN,
                        cloudClerkKey = cloudClerkKey,
                    )

                val fernhill = registry.addServer("https://api.fernhill.example")
                val acmePort = registry.addServer("https://sikemux.acme.example:8443")
                registry.setActiveServer(fernhill.serverId)

                assertEquals(
                    fernhill.serverId,
                    resolveHostSignInPlane(registry, "https://api.fernhill.example")?.serverId,
                )
                assertEquals(
                    fernhill.serverId,
                    resolveHostSignInPlane(registry, "https://app.fernhill.example")?.serverId,
                )
                assertEquals(
                    ServerId.CLOUD,
                    resolveHostSignInPlane(registry, "https://app.sikemux.com")?.serverId,
                )
                assertEquals(
                    fernhill.serverId,
                    resolveHostSignInPlane(registry, null)?.serverId,
                )
                assertNull(resolveHostSignInPlane(registry, "https://unknown.example"))
                assertNull(registry.planeForExplicitOrigin("https://unknown.example"))
                assertNull(registry.planeForOrigin("https://unknown.example"))
                assertNull(registry.planeForOrigin("http://evil.example"))
                assertTrue(
                    unregisteredServerProblem("https://unknown.example:8443")
                        .contains("unknown.example:8443"),
                )

                assertEquals(
                    "Add it at app.sikemux.com/host.",
                    HostSignInRequest.elsewhereFor(registry.cloudPlane),
                )
                assertEquals(
                    "Add it at app.fernhill.example/host.",
                    HostSignInRequest.elsewhereFor(fernhill),
                )
                assertEquals(
                    "Add it at sikemux.acme.example:8443/host.",
                    HostSignInRequest.elsewhereFor(acmePort),
                )
            } finally {
                scope.cancel()
                tempDir.deleteRecursively()
            }
        }

    @Test
    fun `oidc host sign-in triggers reverify callback and retries approve cleanly`() =
        runBlocking {
            val scope = CoroutineScope(SupervisorJob())
            try {
                val secrets = MemorySecrets()
                val seenPaths = mutableListOf<String>()
                val seenAuthHeaders = mutableListOf<String?>()
                val approveCalls = AtomicInteger(0)
                val exchangeCalls = AtomicInteger(0)
                val http =
                    OkHttpClient
                        .Builder()
                        .addInterceptor { chain ->
                            val req = chain.request()
                            seenPaths += "${req.method} ${req.url.encodedPath}"
                            seenAuthHeaders += req.header("Authorization")
                            val (status, body) =
                                when {
                                    req.url.encodedPath == "/v1/auth/oidc/mobile/exchange" -> {
                                        val token =
                                            if (exchangeCalls.incrementAndGet() == 1) "tok-old" else "tok-fresh"
                                        200 to
                                            """
                                            {
                                              "accessToken": "$token",
                                              "expiresAt": 4102444800,
                                              "refreshToken": "ref-1",
                                              "refreshExpiresAt": 4102444800,
                                              "sessionId": "sess_ee",
                                              "user": {
                                                "id": "usr_ee",
                                                "name": "Sam",
                                                "email": "sam@fernhill.example"
                                              }
                                            }
                                            """.trimIndent()
                                    }
                                    req.method == "GET" && req.url.encodedPath == "/v1/host-sign-ins/BCDF-GHJK" ->
                                        200 to
                                            """
                                            {
                                              "key": "${"a".repeat(64)}",
                                              "name": "Build Mac",
                                              "platform": "macos",
                                              "channel": "stable",
                                              "expiresAt": "2026-12-30T10:15:00Z",
                                              "requestedAt": "2026-12-30T10:00:00Z",
                                              "requestedFrom": "203.0.113.10"
                                            }
                                            """.trimIndent()
                                    req.method == "POST" &&
                                        req.url.encodedPath == "/v1/host-sign-ins/BCDF-GHJK/approve" ->
                                        if (approveCalls.incrementAndGet() == 1) {
                                            403 to
                                                """
                                                {
                                                  "error": {
                                                    "code": "reverify_required",
                                                    "message": "Confirm it is you.",
                                                    "requestId": "req_reverify_1",
                                                    "reverifyWithinMinutes": 10
                                                  }
                                                }
                                                """.trimIndent()
                                        } else {
                                            200 to """{"ok":true}"""
                                        }
                                    else -> 200 to """{}"""
                                }
                            Response
                                .Builder()
                                .request(req)
                                .protocol(Protocol.HTTP_1_1)
                                .code(status)
                                .message("OK")
                                .body(body.toResponseBody("application/json".toMediaType()))
                                .build()
                        }.build()

                val serverId = requireNotNull(ServerId.fromOrigin("https://api.fernhill.example"))
                val config =
                    AccountConfig(
                        clerkPublishableKey = "",
                        apiUrl = "https://api.fernhill.example",
                        scheme = "sikemux",
                        googleClientId = "",
                        appVersion = "0.2.5",
                        serverId = serverId,
                        authMode = AuthMode.Oidc,
                        oidc =
                            OidcAuthConfig(
                                providerKind = OidcProviderKind.Microsoft,
                                label = "Microsoft Entra ID",
                                authorizeUrl = "/v1/auth/oidc/start",
                                mobileExchangeUrl = "/v1/auth/oidc/mobile/exchange",
                                refreshUrl = "/v1/auth/oidc/refresh",
                            ),
                        serverName = "Fernhill",
                    )
                val store = AccountStore(config, secrets, StubSigner("2".repeat(64)), StubCleanup(), scope, http)
                val oidcClient = requireNotNull(store.oidcClient)
                oidcClient.exchangeCode("c1", "v1", "sikemux://auth/oidc/callback")

                var reverifyCount = 0
                val request =
                    HostSignInRequest(
                        store = store,
                        elsewhere = "Add it at app.fernhill.example/host.",
                        reverifyOidc = {
                            reverifyCount += 1
                            oidcClient.exchangeCode("c2", "v2", "sikemux://auth/oidc/callback")
                        },
                    )

                val looked = request.look("BCDF-GHJK")
                val check = assertInstanceOf(HostSignInStep.Check::class.java, looked)
                assertEquals("Build Mac", check.host.name)

                val done = assertInstanceOf(HostSignInStep.Done::class.java, request.add(check))
                assertTrue(done.added)
                assertEquals("Build Mac", done.name)
                assertEquals(1, reverifyCount)
                assertEquals(2, approveCalls.get())
                assertTrue(seenPaths.none { it.contains("/v1/auth/oidc/refresh") })
                assertEquals(
                    "Bearer tok-old",
                    seenAuthHeaders[seenPaths.indexOf("POST /v1/host-sign-ins/BCDF-GHJK/approve")],
                )
                assertEquals("Bearer tok-fresh", seenAuthHeaders.last())
            } finally {
                scope.cancel()
            }
        }

    @Test
    fun `recent sign-in maps oidc cancellation and reports elsewhere when callback is absent`() =
        runBlocking {
            val scope = CoroutineScope(SupervisorJob())
            try {
                val secrets = MemorySecrets()
                val http =
                    OkHttpClient
                        .Builder()
                        .addInterceptor { chain ->
                            Response
                                .Builder()
                                .request(chain.request())
                                .protocol(Protocol.HTTP_1_1)
                                .code(200)
                                .message("OK")
                                .body("""{}""".toResponseBody("application/json".toMediaType()))
                                .build()
                        }.build()
                val serverId = requireNotNull(ServerId.fromOrigin("https://api.fernhill.example"))
                val config =
                    AccountConfig(
                        clerkPublishableKey = "",
                        apiUrl = "https://api.fernhill.example",
                        scheme = "sikemux",
                        googleClientId = "",
                        appVersion = "0.2.5",
                        serverId = serverId,
                        authMode = AuthMode.Oidc,
                        oidc =
                            OidcAuthConfig(
                                providerKind = OidcProviderKind.Microsoft,
                                label = "Microsoft Entra ID",
                                authorizeUrl = "/v1/auth/oidc/start",
                                mobileExchangeUrl = "/v1/auth/oidc/mobile/exchange",
                            ),
                    )
                val store = AccountStore(config, secrets, StubSigner("3".repeat(64)), StubCleanup(), scope, http)
                val reverifyError =
                    AccountProblem(
                        status = 403,
                        code = "reverify_required",
                        message = "Confirm it is you.",
                        reverifyWithinMinutes = 10,
                    )

                val cancelling =
                    RecentSignIn(
                        store = store,
                        elsewhere = "Add it at app.fernhill.example/host.",
                        reverifyOidc = { throw SignInCancelled() },
                    )
                assertThrows(ReverifyCancelled::class.java) {
                    runBlocking { cancelling.run<Unit> { throw reverifyError } }
                }

                val withoutCallback =
                    RecentSignIn(
                        store = store,
                        elsewhere = "Add it at app.fernhill.example/host.",
                    )
                val problem =
                    assertThrows(AccountProblem::class.java) {
                        runBlocking { withoutCallback.run<Unit> { throw reverifyError } }
                    }
                assertTrue(problem.message.contains("Add it at app.fernhill.example/host."))
                assertNull(withoutCallback.verify.value)
            } finally {
                scope.cancel()
            }
        }
}
