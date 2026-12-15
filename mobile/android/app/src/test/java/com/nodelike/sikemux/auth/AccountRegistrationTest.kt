package com.nodelike.sikemux.auth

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
import okio.Buffer
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import java.util.Base64

class AccountRegistrationTest {
    private class MemorySecrets : SecretStore {
        private val values = mutableMapOf<String, String>()

        override fun read(name: String): String? = values[name]

        override fun write(
            name: String,
            value: String?,
        ) {
            if (value == null) values.remove(name) else values[name] = value
        }
    }

    private class TrackingSigner(
        initialKey: String,
        override val installationId: String,
    ) : DeviceSigner {
        override var key: String = initialKey
        override val name: String = "Xiaomi 17 Pro"
        val retired = mutableListOf<String>()
        val cleared = mutableListOf<List<String>>()
        private var nextIndex = 1

        override suspend fun replacedKeys(): List<String> = retired.toList()

        override suspend fun clearReplacedKeys(keys: List<String>) {
            cleared += keys
            retired.removeAll(keys.toSet())
        }

        override suspend fun signRegistration(
            nonce: String,
            userId: String,
        ): String = "a".repeat(128)

        override suspend fun signLive(nonce: String): String = "b".repeat(128)

        override suspend fun rotate() {
            retired += key
            nextIndex += 1
            key = nextIndex.toString().repeat(64).take(64)
        }
    }

    private class StubCleanup : SignedOutCleanup {
        override suspend fun forgetAccountData() = Unit
    }

    @Test
    fun forcedSignOutAndReSignInSendsReplacedKeysAndInstallationId() =
        runBlocking {
            val scope = CoroutineScope(SupervisorJob())
            try {
                val secrets = MemorySecrets()
                val oldKey = "1".repeat(64)
                val installId = "9".repeat(64)
                val signer = TrackingSigner(oldKey, installId)
                val jwtPayload =
                    Base64.getUrlEncoder().withoutPadding().encodeToString("""{"exp":4102444800}""".toByteArray())
                val jwt = "eyJhbGciOiJub25lIn0.$jwtPayload.sig"
                val registerBodies = mutableListOf<String>()
                val http =
                    OkHttpClient
                        .Builder()
                        .addInterceptor { chain ->
                            val req = chain.request()
                            val path = req.url.encodedPath
                            val bodyText =
                                Buffer()
                                    .also { req.body?.writeTo(it) }
                                    .readUtf8()
                            val responseBody =
                                when {
                                    path.endsWith("/tokens") -> """{"jwt":"$jwt"}"""
                                    path == "/v1/account/fold/catch" -> """{"ask":false,"mustFold":false}"""
                                    path == "/v1/devices/challenge" ->
                                        """{"nonce":"${"c".repeat(64)}","expiresAt":"2099-01-01T00:00:00Z"}"""
                                    path == "/v1/devices" && req.method == "POST" -> {
                                        registerBodies += bodyText
                                        """{"key":"${signer.key}","role":"client","name":"Xiaomi 17 Pro",""" +
                                            """"platform":"android","createdAt":"2026-12-15T00:00:00Z",""" +
                                            """"lastSeenAt":null}"""
                                    }
                                    path == "/v1/devices" && req.method == "GET" -> """{"devices":[]}"""
                                    else -> """{}"""
                                }
                            Response
                                .Builder()
                                .request(req)
                                .protocol(Protocol.HTTP_1_1)
                                .code(200)
                                .message("OK")
                                .body(responseBody.toResponseBody("application/json".toMediaType()))
                                .build()
                        }.build()
                val config =
                    AccountConfig(
                        clerkPublishableKey =
                            "pk_test_" + Base64.getEncoder().encodeToString("clerk.example.test$".toByteArray()),
                        apiUrl = "https://api.example.test",
                        scheme = "sikemux",
                        googleClientId = "client-id",
                        appVersion = "0.2.2",
                    )
                val store = AccountStore(config, secrets, signer, StubCleanup(), scope, http)
                store.background()
                store.signOutHere(confirmed = false)
                assertEquals(listOf(oldKey), signer.retired)

                val user = ClerkUser(id = "user_1", firstName = "Kishore")
                val client =
                    ClerkClientState(
                        sessions =
                            listOf(
                                ClerkSession(
                                    id = "sess_new",
                                    status = ClerkStatus.Active,
                                    user = user,
                                    lastActiveToken = ClerkToken(jwt = jwt),
                                ),
                            ),
                    )
                store.activate("sess_new", client, provider = "google")
                repeat(40) {
                    if (registerBodies.isNotEmpty() && signer.cleared.isNotEmpty()) return@repeat
                    delay(25)
                }

                assertEquals(1, registerBodies.size)
                val sent = accountJson.decodeFromString(DeviceRegistration.serializer(), registerBodies.single())
                assertEquals(listOf(oldKey), sent.replaces)
                assertEquals(installId, sent.installationId)
                assertEquals(listOf(listOf(oldKey)), signer.cleared)
                assertTrue(signer.retired.isEmpty())
            } finally {
                scope.cancel()
            }
        }
}
