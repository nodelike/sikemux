package com.nodelike.sikemux.auth

import com.nodelike.sikemux.core.AuthConfig
import com.nodelike.sikemux.core.AuthMode
import com.nodelike.sikemux.core.KeyValueVault
import com.nodelike.sikemux.core.OidcAuthConfig
import com.nodelike.sikemux.core.OidcProviderKind
import com.nodelike.sikemux.core.PushConfig
import com.nodelike.sikemux.core.PushMode
import com.nodelike.sikemux.core.Relay
import com.nodelike.sikemux.core.ServerId
import com.nodelike.sikemux.core.WireNetwork
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Protocol
import okhttp3.Response
import okhttp3.ResponseBody.Companion.toResponseBody
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import java.nio.file.Files
import java.util.Base64

class ServerRegistryMultiServerTest {
    private class MemoryVault : KeyValueVault {
        val entries = mutableMapOf<String, String>()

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

    @Test
    fun addsCustomServerWithIsolatedStorageRelaysAndCleanRemoval() =
        runBlocking {
            val scope = CoroutineScope(SupervisorJob())
            val tempDir = Files.createTempDirectory("sikemux-registry-test").toFile()
            try {
                val vault = MemoryVault()
                val secrets = MemorySecrets()
                val cloudClerkKey =
                    "pk_test_" + Base64.getEncoder().encodeToString("clerk.example.test$".toByteArray())
                val swishxConfig =
                    """
                    {
                      "serverName": "SwishX",
                      "provider": "oidc",
                      "authMode": "oidc",
                      "apiOrigin": "https://sikemux.swishx.com",
                      "appOrigin": "https://sikemux.swishx.com",
                      "oidc": {
                        "providerKind": "microsoft",
                        "label": "Microsoft Entra ID",
                        "authorizeUrl": "https://sikemux.swishx.com/v1/auth/oidc/start",
                        "mobileExchangeUrl": "https://sikemux.swishx.com/v1/auth/oidc/mobile/exchange",
                        "refreshUrl": "https://sikemux.swishx.com/v1/auth/oidc/refresh",
                        "logoutUrl": "https://sikemux.swishx.com/v1/auth/oidc/logout"
                      },
                      "network": {
                        "relays": [{"url": "https://relay.swishx.internal", "region": "blr"}]
                      },
                      "push": {"mode": "none", "relayAllowed": false}
                    }
                    """.trimIndent()
                val http =
                    OkHttpClient
                        .Builder()
                        .addInterceptor { chain ->
                            val req = chain.request()
                            val (code, body) =
                                when {
                                    req.url.host == "sikemux.swishx.com" && req.url.encodedPath == "/v1/auth/config" ->
                                        200 to swishxConfig
                                    else -> 200 to """{"devices":[]}"""
                                }
                            Response
                                .Builder()
                                .request(req)
                                .protocol(Protocol.HTTP_1_1)
                                .code(code)
                                .message("OK")
                                .body(body.toResponseBody("application/json".toMediaType()))
                                .build()
                        }.build()

                val registry =
                    ServerRegistry(
                        storageDir = tempDir,
                        vault = vault,
                        secrets = secrets,
                        httpClient = http,
                        scope = scope,
                        defaultDeviceName = { "Pixel 9" },
                        installationIdProvider = { "a".repeat(64) },
                        signerFactory = { store ->
                            StubSigner(if (store.serverId.isCloud) "1".repeat(64) else "2".repeat(64))
                        },
                        cloudOrigin = ServerId.CLOUD_ORIGIN,
                        cloudClerkKey = cloudClerkKey,
                    )

                assertEquals(listOf(ServerId.CLOUD), registry.servers.value.map { it.id })
                assertEquals(ServerId.CLOUD, registry.activeServerId.value)

                val swishx = registry.addServer("https://sikemux.swishx.com")
                assertFalse(swishx.serverId.isCloud)
                assertEquals(2, registry.servers.value.size)
                assertEquals(swishx.serverId, registry.activeServerId.value)
                assertFalse(swishx.pushEnabled)
                assertEquals(listOf("https://relay.swishx.internal"), swishx.relayDirectory.relays().map { it.url })
                assertFalse(swishx.relayDirectory.relays().any { it.url.contains("relay.sikemux.com") })

                // Seed distinct secrets on Cloud vs SwishX and verify removing SwishX leaves Cloud intact
                secrets.write("sikemux.clerk-client", "cloud-session")
                secrets.write(
                    "sikemux.oidc-session.${swishx.serverId.value}",
                    """{"accessToken":"tok","user":{"id":"u1"}}""",
                )

                assertFalse(registry.removeServer(ServerId.CLOUD))
                assertTrue(registry.removeServer(swishx.serverId))
                assertNull(registry.plane(swishx.serverId))
                assertEquals(ServerId.CLOUD, registry.activeServerId.value)
                assertEquals("cloud-session", secrets.read("sikemux.clerk-client"))
                assertNull(secrets.read("sikemux.oidc-session.${swishx.serverId.value}"))
                assertTrue(swishx.relayDirectory.relays().isEmpty())
            } finally {
                scope.cancel()
                tempDir.deleteRecursively()
            }
        }

    @Test
    fun surfacesDevicePendingApprovalOnSelfHostedOidcServer() =
        runBlocking {
            val scope = CoroutineScope(SupervisorJob())
            val tempDir = Files.createTempDirectory("sikemux-pending-test").toFile()
            try {
                val secrets = MemorySecrets()
                val pendingBody =
                    """{"error":{"code":"device_pending_approval",""" +
                        """"message":"Waiting for an admin to approve this phone.","requestId":"req_1"}}"""
                val http =
                    OkHttpClient
                        .Builder()
                        .addInterceptor { chain ->
                            val req = chain.request()
                            val (code, body) =
                                when {
                                    req.url.encodedPath == "/v1/auth/oidc/mobile/exchange" ->
                                        200 to
                                            """
                                            {
                                              "accessToken": "oidc-jwt-1",
                                              "expiresAt": 4102444800,
                                              "refreshToken": "ref-1",
                                              "user": {"id": "usr_swishx", "name": "Kishore", "email": "k@swishx.com"}
                                            }
                                            """.trimIndent()
                                    req.url.encodedPath == "/v1/devices/challenge" ->
                                        200 to """{"nonce":"${"d".repeat(64)}","expiresAt":"2099-01-01T00:00:00Z"}"""
                                    req.url.encodedPath == "/v1/devices" && req.method == "POST" ->
                                        403 to pendingBody
                                    else -> 200 to """{"devices":[]}"""
                                }
                            Response
                                .Builder()
                                .request(req)
                                .protocol(Protocol.HTTP_1_1)
                                .code(code)
                                .message(if (code == 200) "OK" else "Forbidden")
                                .body(body.toResponseBody("application/json".toMediaType()))
                                .build()
                        }.build()

                val swishxRelay = Relay(url = "https://relay.swishx.internal", region = "blr")
                val config =
                    AccountConfig.forServer(
                        origin = "https://sikemux.swishx.com",
                        authConfig =
                            AuthConfig(
                                serverName = "SwishX",
                                provider = AuthMode.Oidc,
                                authMode = AuthMode.Oidc,
                                apiOrigin = "https://sikemux.swishx.com",
                                oidc =
                                    OidcAuthConfig(
                                        providerKind = OidcProviderKind.Microsoft,
                                        label = "Microsoft Entra ID",
                                        authorizeUrl = "https://sikemux.swishx.com/v1/auth/oidc/start",
                                        mobileExchangeUrl = "https://sikemux.swishx.com/v1/auth/oidc/mobile/exchange",
                                    ),
                                network = WireNetwork(relays = listOf(swishxRelay)),
                                push = PushConfig(mode = PushMode.None, relayAllowed = false),
                            ),
                        scheme = "sikemux",
                        appVersion = "0.2.5",
                    )
                val store =
                    AccountStore(
                        config = config,
                        secrets = secrets,
                        signer = StubSigner("2".repeat(64)),
                        cleanup =
                            object : SignedOutCleanup {
                                override suspend fun forgetAccountData() = Unit
                            },
                        scope = scope,
                        http = http,
                    )
                store.background()
                val oidc = requireNotNull(store.oidcClient)
                val session = oidc.exchangeCode("code-1", "verifier-1", "sikemux://auth/oidc/callback")
                store.activateOidc(session)

                repeat(40) {
                    val state = store.state.value as? AccountState.SignedIn
                    if (state?.registration is Registration.PendingApproval) return@repeat
                    delay(25)
                }

                val signedIn = requireNotNull(store.state.value as? AccountState.SignedIn)
                assertTrue(signedIn.registration is Registration.PendingApproval)
                val pending = signedIn.registration as Registration.PendingApproval
                assertTrue(pending.message.contains("approve", ignoreCase = true))
            } finally {
                scope.cancel()
                tempDir.deleteRecursively()
            }
        }
}
