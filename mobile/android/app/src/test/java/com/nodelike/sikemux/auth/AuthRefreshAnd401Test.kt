package com.nodelike.sikemux.auth

import com.nodelike.sikemux.core.AuthMode
import com.nodelike.sikemux.core.OidcAuthConfig
import com.nodelike.sikemux.core.OidcProviderKind
import com.nodelike.sikemux.core.RevokeReason
import com.nodelike.sikemux.core.ServerId
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Protocol
import okhttp3.Request
import okhttp3.Response
import okhttp3.ResponseBody.Companion.toResponseBody
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import okio.ByteString
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import org.junit.jupiter.api.assertThrows
import java.io.IOException
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.atomic.AtomicInteger

class AuthRefreshAnd401Test {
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

    private class StubSigner : DeviceSigner {
        override val key: String = "2".repeat(64)
        override val name: String = "Pixel 9"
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

    private class RecordingLiveListener : LiveAccount.Listener {
        val readyCount = AtomicInteger(0)
        val expiredCount = AtomicInteger(0)
        val lostCount = AtomicInteger(0)

        override fun hostsChanged() = Unit

        override fun stashChanged() = Unit

        override fun deviceAdded(key: String) = Unit

        override fun ready() {
            readyCount.incrementAndGet()
        }

        override fun lost() {
            lostCount.incrementAndGet()
        }

        override fun gone(reason: RevokeReason) = Unit

        override fun expired() {
            expiredCount.incrementAndGet()
        }
    }

    private class FakeWebSocket(
        private val req: Request,
        private val onSend: (FakeWebSocket, String) -> Unit,
    ) : WebSocket {
        val sent = CopyOnWriteArrayList<String>()

        override fun request(): Request = req

        override fun queueSize(): Long = 0L

        override fun send(text: String): Boolean {
            sent += text
            onSend(this, text)
            return true
        }

        override fun send(bytes: ByteString): Boolean = true

        override fun close(
            code: Int,
            reason: String?,
        ): Boolean = true

        override fun cancel() = Unit
    }

    private class FakeWebSocketHttp(
        private val onConnect: (Int, FakeWebSocket, WebSocketListener) -> Unit,
        private val onClientSend: (Int, FakeWebSocket, WebSocketListener, String) -> Unit = { _, _, _, _ -> },
    ) : OkHttpClient() {
        val connects = AtomicInteger(0)
        val allSent = CopyOnWriteArrayList<String>()

        override fun newWebSocket(
            request: Request,
            listener: WebSocketListener,
        ): WebSocket {
            val index = connects.incrementAndGet()
            val socket =
                FakeWebSocket(request) { ws, text ->
                    allSent += text
                    onClientSend(index, ws, listener, text)
                }
            onConnect(index, socket, listener)
            return socket
        }
    }

    private fun oidcConfig(): AccountConfig {
        val origin = "https://sikemux.fernhill.example"
        val serverId = requireNotNull(ServerId.fromOrigin(origin))
        return AccountConfig(
            clerkPublishableKey = "",
            apiUrl = origin,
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
                    logoutUrl = "/v1/auth/oidc/logout",
                ),
            serverName = "Fernhill",
        )
    }

    private fun seedSession(
        secrets: MemorySecrets,
        config: AccountConfig,
        session: OidcSession,
    ) {
        secrets.write(
            config.secretKey("sikemux.oidc-session"),
            accountJson.encodeToString(OidcSession.serializer(), session),
        )
    }

    private fun jsonResponse(
        req: Request,
        code: Int,
        body: String,
    ): Response =
        Response
            .Builder()
            .request(req)
            .protocol(Protocol.HTTP_1_1)
            .code(code)
            .message(if (code in 200..299) "OK" else "Error")
            .body(body.toResponseBody("application/json".toMediaType()))
            .build()

    @Test
    fun oidcRefreshPersistsExpiredAndClearsRefreshTokenOn401AndInvalidGrant() =
        runBlocking {
            val cases =
                listOf(
                    401 to """{"error":{"code":"unauthorized","message":"Revoked"}}""",
                    400 to """{"error":"invalid_grant","error_description":"Refresh token revoked"}""",
                    400 to """{"error":{"code":"invalid_grant","message":"Refresh token expired"}}""",
                )
            for ((status, body) in cases) {
                val secrets = MemorySecrets()
                val config = oidcConfig()
                val nowMs = 1_700_000_000_000L
                seedSession(
                    secrets,
                    config,
                    OidcSession(
                        accessToken = "stale-tok",
                        refreshToken = "dead-refresh",
                        expiresAtMs = nowMs - 1_000L,
                        user = OidcUser(id = "usr_1", name = "Alex", email = "alex@fernhill.example"),
                    ),
                )
                val http =
                    OkHttpClient
                        .Builder()
                        .addInterceptor { chain -> jsonResponse(chain.request(), status, body) }
                        .build()
                val client = OidcSessionClient(config, secrets, http, now = { nowMs })

                val problem = assertThrows<AccountProblem> { runBlocking { client.token() } }
                assertEquals(AccountProblem.UNAUTHORIZED, problem.status)

                val reloaded = OidcSessionClient(config, secrets, http, now = { nowMs }).savedSession()
                assertTrue(reloaded != null && reloaded.expired)
                assertNull(reloaded?.refreshToken)
                assertEquals("", reloaded?.accessToken)
                assertEquals("usr_1", reloaded?.user?.id)

                val scope = CoroutineScope(SupervisorJob())
                try {
                    val store = AccountStore(config, secrets, StubSigner(), StubCleanup(), scope, http, now = { nowMs })
                    store.load()
                    assertTrue(store.state.value is AccountState.Expired)
                    assertNull(store.token())
                } finally {
                    scope.cancel()
                }
            }
        }

    @Test
    fun oidcRefreshPreservesSessionOnOfflineAnd5xxErrors() =
        runBlocking {
            val secrets = MemorySecrets()
            val config = oidcConfig()
            val nowMs = 1_700_000_000_000L
            seedSession(
                secrets,
                config,
                OidcSession(
                    accessToken = "stale-tok",
                    refreshToken = "keep-me-refresh",
                    expiresAtMs = nowMs - 1_000L,
                    user = OidcUser(id = "usr_1", name = "Alex"),
                ),
            )
            val offlineHttp =
                OkHttpClient
                    .Builder()
                    .addInterceptor { throw IOException("Network unreachable") }
                    .build()
            val client = OidcSessionClient(config, secrets, offlineHttp, now = { nowMs })

            val offline = assertThrows<AccountProblem> { runBlocking { client.token() } }
            assertNull(offline.status)
            assertTrue(offline.unreachable)
            assertTrue(offline.retryable)

            val savedAfterOffline = OidcSessionClient(config, secrets, offlineHttp, now = { nowMs }).savedSession()
            assertFalse(savedAfterOffline?.expired ?: true)
            assertEquals("keep-me-refresh", savedAfterOffline?.refreshToken)

            val server503Http =
                OkHttpClient
                    .Builder()
                    .addInterceptor { chain -> jsonResponse(chain.request(), 503, """{"error":"unavailable"}""") }
                    .build()
            val client503 = OidcSessionClient(config, secrets, server503Http, now = { nowMs })
            val err503 = assertThrows<AccountProblem> { runBlocking { client503.token() } }
            assertEquals(503, err503.status)
            assertTrue(err503.unreachable)

            val savedAfter503 = OidcSessionClient(config, secrets, server503Http, now = { nowMs }).savedSession()
            assertFalse(savedAfter503?.expired ?: true)
            assertEquals("keep-me-refresh", savedAfter503?.refreshToken)
        }

    @Test
    fun accountApiRetriesOnceWithFreshTokenOnHttp401AndRecovers() =
        runBlocking {
            val secrets = MemorySecrets()
            val config = oidcConfig()
            val nowMs = 1_700_000_000_000L
            seedSession(
                secrets,
                config,
                OidcSession(
                    accessToken = "stale-tok",
                    refreshToken = "ref-1",
                    expiresAtMs = nowMs + 3_600_000L,
                    user = OidcUser(id = "usr_1", name = "Alex"),
                ),
            )
            val seenAuth = mutableListOf<String?>()
            val refreshCalls = AtomicInteger(0)
            val http =
                OkHttpClient
                    .Builder()
                    .addInterceptor { chain ->
                        val req = chain.request()
                        when (req.url.encodedPath) {
                            "/v1/auth/oidc/refresh" -> {
                                refreshCalls.incrementAndGet()
                                jsonResponse(
                                    req,
                                    200,
                                    """{"accessToken":"fresh-tok","refreshToken":"ref-2","expiresIn":3600}""",
                                )
                            }
                            "/v1/devices" -> {
                                val auth = req.header("Authorization")
                                seenAuth += auth
                                if (auth == "Bearer stale-tok") {
                                    jsonResponse(
                                        req,
                                        401,
                                        """{"error":{"code":"unauthorized","message":"Expired","requestId":"r1"}}""",
                                    )
                                } else {
                                    jsonResponse(req, 200, """{"devices":[]}""")
                                }
                            }
                            else -> jsonResponse(req, 200, """{}""")
                        }
                    }.build()
            val scope = CoroutineScope(SupervisorJob())
            try {
                val store = AccountStore(config, secrets, StubSigner(), StubCleanup(), scope, http, now = { nowMs })
                store.background()
                val hosts = store.api.hosts()
                assertTrue(hosts.isEmpty())
                assertEquals(1, refreshCalls.get())
                assertEquals(listOf("Bearer stale-tok", "Bearer fresh-tok"), seenAuth)
                assertFalse(store.state.value is AccountState.Expired)
            } finally {
                scope.cancel()
            }
        }

    @Test
    fun accountApiExpiresAfterSingleBounded401RetryAndNeverExpiresOnOfflineRefresh() =
        runBlocking {
            val secrets = MemorySecrets()
            val config = oidcConfig()
            val nowMs = 1_700_000_000_000L
            seedSession(
                secrets,
                config,
                OidcSession(
                    accessToken = "stale-tok",
                    refreshToken = "ref-1",
                    expiresAtMs = nowMs + 3_600_000L,
                    user = OidcUser(id = "usr_1", name = "Alex"),
                ),
            )
            // Case 1: resource returns 401, refresh fails offline -> must NOT expire.
            val offlineHttp =
                OkHttpClient
                    .Builder()
                    .addInterceptor { chain ->
                        val req = chain.request()
                        if (req.url.encodedPath == "/v1/auth/oidc/refresh") {
                            throw IOException("offline")
                        }
                        jsonResponse(
                            req,
                            401,
                            """{"error":{"code":"unauthorized","message":"Expired","requestId":"r1"}}""",
                        )
                    }.build()
            val scope1 = CoroutineScope(SupervisorJob())
            try {
                val store =
                    AccountStore(config, secrets, StubSigner(), StubCleanup(), scope1, offlineHttp, now = { nowMs })
                store.background()
                val err = assertThrows<AccountProblem> { runBlocking { store.api.hosts() } }
                assertNull(err.status)
                assertTrue(err.unreachable)
                assertFalse(store.state.value is AccountState.Expired)
                assertFalse(requireNotNull(store.oidcClient?.savedSession()).expired)
            } finally {
                scope1.cancel()
            }

            // Case 2: resource returns 401 even after fresh token -> bounded to 2 calls, then expires & persists.
            val resourceCalls = AtomicInteger(0)
            val refreshCalls = AtomicInteger(0)
            val always401Http =
                OkHttpClient
                    .Builder()
                    .addInterceptor { chain ->
                        val req = chain.request()
                        when (req.url.encodedPath) {
                            "/v1/auth/oidc/refresh" -> {
                                refreshCalls.incrementAndGet()
                                jsonResponse(
                                    req,
                                    200,
                                    """{"accessToken":"fresh-tok","refreshToken":"ref-2","expiresIn":3600}""",
                                )
                            }
                            else -> {
                                resourceCalls.incrementAndGet()
                                jsonResponse(
                                    req,
                                    401,
                                    """{"error":{"code":"unauthorized","message":"Rejected","requestId":"r2"}}""",
                                )
                            }
                        }
                    }.build()
            val scope2 = CoroutineScope(SupervisorJob())
            try {
                val store =
                    AccountStore(config, secrets, StubSigner(), StubCleanup(), scope2, always401Http, now = { nowMs })
                store.background()
                val err = assertThrows<AccountProblem> { runBlocking { store.api.hosts() } }
                assertEquals(AccountProblem.UNAUTHORIZED, err.status)
                assertEquals(1, refreshCalls.get())
                assertEquals(2, resourceCalls.get())
                assertTrue(store.state.value is AccountState.Expired)
                val persisted = requireNotNull(store.oidcClient?.savedSession())
                assertTrue(persisted.expired)
                assertNull(persisted.refreshToken)
            } finally {
                scope2.cancel()
            }
        }

    @Test
    fun liveAccountRefreshesOnceOn4401AndRecoversWhenReady() =
        runBlocking {
            val scope = CoroutineScope(SupervisorJob())
            try {
                val config = oidcConfig()
                val secrets = MemorySecrets()
                val listener = RecordingLiveListener()
                val tokenRequests = CopyOnWriteArrayList<Boolean>()
                val http =
                    FakeWebSocketHttp(
                        onConnect = { _, _, wsListener ->
                            wsListener.onMessage(
                                FakeWebSocket(Request.Builder().url("https://example.test").build()) { _, _ -> },
                                """{"type":"challenge","nonce":"nonce-1","expiresAt":"2099-01-01T00:00:00Z"}""",
                            )
                        },
                        onClientSend = { attempt, ws, wsListener, text ->
                            if (attempt == 1 && text.contains("stale-tok")) {
                                wsListener.onClosing(ws, LiveCloseCode.UNAUTHENTICATED, "expired")
                            } else if (attempt == 2 && text.contains("fresh-tok")) {
                                wsListener.onMessage(ws, """{"type":"ready","latest":1,"heartbeatMs":25000}""")
                            }
                        },
                    )
                val live =
                    LiveAccount(
                        config = config,
                        http = http,
                        signer = StubSigner(),
                        secrets = secrets,
                        token = { fresh ->
                            tokenRequests += fresh
                            if (fresh) "fresh-tok" else "stale-tok"
                        },
                        scope = scope,
                        listener = listener,
                    )
                live.start()
                repeat(40) {
                    if (listener.readyCount.get() == 1) return@repeat
                    live.nudge()
                    delay(25)
                }
                assertEquals(2, http.connects.get())
                assertEquals(listOf(false, true), tokenRequests)
                assertEquals(1, listener.readyCount.get())
                assertEquals(0, listener.expiredCount.get())
                live.stop()
            } finally {
                scope.cancel()
            }
        }

    @Test
    fun liveAccountStopsAndExpiresOnRepeated4401OrNullOrUnauthorizedToken() =
        runBlocking {
            val config = oidcConfig()
            val secrets = MemorySecrets()

            val challengeMsg = """{"type":"challenge","nonce":"n","expiresAt":"2099-01-01T00:00:00Z"}"""

            // Subcase A: persistent 4401 even after single fresh refresh -> stops after 2 connects and fires expired.
            val scopeA = CoroutineScope(SupervisorJob())
            try {
                val listener = RecordingLiveListener()
                val tokenRequests = CopyOnWriteArrayList<Boolean>()
                val http =
                    FakeWebSocketHttp(
                        onConnect = { _, ws, wsListener ->
                            wsListener.onMessage(ws, challengeMsg)
                        },
                        onClientSend = { _, ws, wsListener, _ ->
                            wsListener.onClosing(ws, LiveCloseCode.UNAUTHENTICATED, "rejected")
                        },
                    )
                val live =
                    LiveAccount(
                        config = config,
                        http = http,
                        signer = StubSigner(),
                        secrets = secrets,
                        token = { fresh ->
                            tokenRequests += fresh
                            if (fresh) "fresh-tok" else "stale-tok"
                        },
                        scope = scopeA,
                        listener = listener,
                    )
                live.start()
                repeat(40) {
                    if (listener.expiredCount.get() > 0) return@repeat
                    live.nudge()
                    delay(25)
                }
                delay(150)
                assertEquals(2, http.connects.get())
                assertEquals(listOf(false, true), tokenRequests)
                assertEquals(1, listener.expiredCount.get())
            } finally {
                scopeA.cancel()
            }

            // Subcase B: null token -> never sends liveHello, stops and fires expired.
            val scopeB = CoroutineScope(SupervisorJob())
            try {
                val listener = RecordingLiveListener()
                val http =
                    FakeWebSocketHttp(
                        onConnect = { _, ws, wsListener ->
                            wsListener.onMessage(ws, challengeMsg)
                        },
                    )
                val live =
                    LiveAccount(
                        config = config,
                        http = http,
                        signer = StubSigner(),
                        secrets = secrets,
                        token = { null },
                        scope = scopeB,
                        listener = listener,
                    )
                live.start()
                repeat(40) {
                    if (listener.expiredCount.get() > 0) return@repeat
                    delay(25)
                }
                delay(150)
                assertEquals(1, http.connects.get())
                assertTrue(http.allSent.isEmpty())
                assertEquals(1, listener.expiredCount.get())
            } finally {
                scopeB.cancel()
            }

            // Subcase C: token throws 401 AccountProblem -> not swallowed into reconnect loop.
            val scopeC = CoroutineScope(SupervisorJob())
            try {
                val listener = RecordingLiveListener()
                val http =
                    FakeWebSocketHttp(
                        onConnect = { _, ws, wsListener ->
                            wsListener.onMessage(ws, challengeMsg)
                        },
                    )
                val live =
                    LiveAccount(
                        config = config,
                        http = http,
                        signer = StubSigner(),
                        secrets = secrets,
                        token = { throw AccountProblem.signInAgain() },
                        scope = scopeC,
                        listener = listener,
                    )
                live.start()
                repeat(40) {
                    if (listener.expiredCount.get() > 0) return@repeat
                    delay(25)
                }
                delay(150)
                assertEquals(1, http.connects.get())
                assertTrue(http.allSent.isEmpty())
                assertEquals(1, listener.expiredCount.get())
            } finally {
                scopeC.cancel()
            }
        }
}
