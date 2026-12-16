package com.nodelike.sikemux.auth

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.runBlocking
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Protocol
import okhttp3.Response
import okhttp3.ResponseBody.Companion.toResponseBody
import okio.Buffer
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertNotEquals
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import org.junit.jupiter.api.assertThrows
import java.net.URLDecoder
import java.util.Base64

class ProviderSignInTest {
    private data class RecordedCall(
        val method: String,
        val path: String,
        val isNative: String?,
        val xMobile: String?,
        val form: Map<String, String>,
    )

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

    private class StubSigner : DeviceSigner {
        override val key: String = "pub-key"
        override val name: String = "Pixel"
        override val installationId: String? = null

        override suspend fun replacedKeys(): List<String> = emptyList()

        override suspend fun clearReplacedKeys(keys: List<String>) = Unit

        override suspend fun signRegistration(
            nonce: String,
            userId: String,
        ): String = "sig"

        override suspend fun signLive(nonce: String): String = "sig"

        override suspend fun rotate() = Unit
    }

    private class StubCleanup : SignedOutCleanup {
        override suspend fun forgetAccountData() = Unit
    }

    private val testConfig =
        AccountConfig(
            clerkPublishableKey =
                "pk_test_" + Base64.getEncoder().encodeToString("clerk.example.test$".toByteArray()),
            apiUrl = "https://api.example.test",
            scheme = "sikemux",
            googleClientId = "225181228835-example.apps.googleusercontent.com",
            appVersion = "0.2.2",
        )

    private fun fakeClient(
        calls: MutableList<RecordedCall>,
        respond: (RecordedCall) -> Pair<Int, String>,
    ): OkHttpClient =
        OkHttpClient
            .Builder()
            .addInterceptor { chain ->
                val request = chain.request()
                val buffer = Buffer()
                request.body?.writeTo(buffer)
                val form =
                    buffer
                        .readUtf8()
                        .split('&')
                        .filter { it.isNotEmpty() }
                        .associate { pair ->
                            val key = URLDecoder.decode(pair.substringBefore('='), Charsets.UTF_8.name())
                            val value = URLDecoder.decode(pair.substringAfter('=', ""), Charsets.UTF_8.name())
                            key to value
                        }
                val recorded =
                    RecordedCall(
                        method = request.method,
                        path = request.url.encodedPath,
                        isNative = request.url.queryParameter("_is_native"),
                        xMobile = request.header("x-mobile"),
                        form = form,
                    )
                calls += recorded
                val (status, body) = respond(recorded)
                Response
                    .Builder()
                    .request(request)
                    .protocol(Protocol.HTTP_1_1)
                    .code(status)
                    .message("OK")
                    .header("Authorization", "client-jwt")
                    .body(body.toResponseBody("application/json".toMediaType()))
                    .build()
            }.build()

    @Test
    fun googleCredentialParamsAlwaysGenerateFreshNonEmptyNonce() {
        val first = googleCredentialParams("client-id")
        val second = googleCredentialParams("client-id")
        assertEquals("client-id", first.serverClientId)
        assertTrue(first.nonce.isNotBlank())
        assertTrue(second.nonce.isNotBlank())
        assertNotEquals(first.nonce, second.nonce)
    }

    @Test
    fun googleTokenSignInSendsGoogleOneTapWithMobileHeadersAndActivatesSession() =
        runBlocking {
            val calls = mutableListOf<RecordedCall>()
            val http =
                fakeClient(calls) { recorded ->
                    when (recorded.path) {
                        "/v1/client/sign_ins" ->
                            200 to
                                """
                                {
                                  "response": {"id": "sia_1", "status": "complete", "created_session_id": "sess_1"},
                                  "client": {
                                    "last_active_session_id": "sess_1",
                                    "sessions": [{
                                      "id": "sess_1",
                                      "status": "active",
                                      "user": {
                                        "id": "user_1",
                                        "email_addresses": [{"id": "e1", "email_address": "a@b.c"}]
                                      },
                                      "last_active_token": {"jwt": "head.e30.sig"}
                                    }]
                                  }
                                }
                                """.trimIndent()
                        else -> 503 to """{"error":{"code":"offline","message":"offline"}}"""
                    }
                }
            val scope = CoroutineScope(SupervisorJob())
            try {
                val store = AccountStore(testConfig, MemorySecrets(), StubSigner(), StubCleanup(), scope, http)
                ProviderSignIn(store).signInWithGoogleToken("google-id-token")

                val clerkCall = calls.first { it.path == "/v1/client/sign_ins" }
                assertEquals("POST", clerkCall.method)
                assertEquals("1", clerkCall.isNative)
                assertEquals("1", clerkCall.xMobile)
                assertEquals("google_one_tap", clerkCall.form["strategy"])
                assertEquals("google-id-token", clerkCall.form["token"])
                assertEquals("sess_1", store.sessionId)
            } finally {
                scope.cancel()
            }
        }

    @Test
    fun googleTokenSignInCreatesAccountWhenClerkReportsExternalAccountNotFound() =
        runBlocking {
            val calls = mutableListOf<RecordedCall>()
            val http =
                fakeClient(calls) { recorded ->
                    when (recorded.path) {
                        "/v1/client/sign_ins" ->
                            422 to
                                """
                                {
                                  "errors": [{
                                    "code": "external_account_not_found",
                                    "message": "Not found",
                                    "long_message": "The External Account was not found."
                                  }]
                                }
                                """.trimIndent()
                        "/v1/client/sign_ups" ->
                            200 to
                                """
                                {
                                  "response": {"id": "sua_1", "status": "complete", "created_session_id": "sess_new"},
                                  "client": {
                                    "last_active_session_id": "sess_new",
                                    "sessions": [{
                                      "id": "sess_new",
                                      "status": "active",
                                      "user": {
                                        "id": "user_2",
                                        "email_addresses": [{"id": "e2", "email_address": "new@b.c"}]
                                      },
                                      "last_active_token": {"jwt": "head.e30.sig"}
                                    }]
                                  }
                                }
                                """.trimIndent()
                        else -> 503 to """{"error":{"code":"offline","message":"offline"}}"""
                    }
                }
            val scope = CoroutineScope(SupervisorJob())
            try {
                val store = AccountStore(testConfig, MemorySecrets(), StubSigner(), StubCleanup(), scope, http)
                ProviderSignIn(store).signInWithGoogleToken("new-user-token")

                val signUp = calls.first { it.path == "/v1/client/sign_ups" }
                assertEquals("google_one_tap", signUp.form["strategy"])
                assertEquals("new-user-token", signUp.form["token"])
                assertEquals("1", signUp.xMobile)
                assertEquals("sess_new", store.sessionId)
            } finally {
                scope.cancel()
            }
        }

    @Test
    fun clerkAuthorizationInvalidSurfacesWithoutSpuriousSignUp() =
        runBlocking {
            val calls = mutableListOf<RecordedCall>()
            val http =
                fakeClient(calls) {
                    403 to
                        """
                        {
                          "errors": [{
                            "code": "authorization_invalid",
                            "message": "Unauthorized request",
                            "long_message": "You are not authorized to perform this request"
                          }]
                        }
                        """.trimIndent()
                }
            val scope = CoroutineScope(SupervisorJob())
            try {
                val store = AccountStore(testConfig, MemorySecrets(), StubSigner(), StubCleanup(), scope, http)
                val problem =
                    assertThrows<AccountProblem> {
                        ProviderSignIn(store).signInWithGoogleToken("token-without-nonce")
                    }
                assertEquals(403, problem.status)
                assertEquals("authorization_invalid", problem.code)
                assertEquals("You are not authorized to perform this request", problem.message)
                assertEquals(listOf("/v1/client/sign_ins"), calls.map { it.path })
            } finally {
                scope.cancel()
            }
        }

    @Test
    fun providerFailuresAreDistinguishedFromUserCancellation() {
        assertTrue(isGoogleProviderFailure("[28436] Caller has been temporarily blocked"))
        assertTrue(isGoogleProviderFailure("16: Account reauth failed."))
        assertFalse(isGoogleProviderFailure("16: Caller has been cancelled by user"))
        assertFalse(isGoogleProviderFailure("activity is cancelled by the user."))
        assertFalse(isGoogleProviderFailure(null))
    }

    @Test
    fun googleSignInRecordsGoogleProviderEvenWhenAppleIsFirstExternalAccount() =
        runBlocking {
            val calls = mutableListOf<RecordedCall>()
            val http =
                fakeClient(calls) { recorded ->
                    when (recorded.path) {
                        "/v1/client/sign_ins" ->
                            200 to
                                """
                                {
                                  "response": {"id": "sia_1", "status": "complete", "created_session_id": "sess_1"},
                                  "client": {
                                    "last_active_session_id": "sess_1",
                                    "sessions": [{
                                      "id": "sess_1",
                                      "status": "active",
                                      "user": {
                                        "id": "user_1",
                                        "first_name": "Kishore",
                                        "last_name": "Gunalan",
                                        "has_image": false,
                                        "external_accounts": [
                                          {"provider": "oauth_apple", "updated_at": 1000},
                                          {"provider": "oauth_google", "updated_at": 2000, "avatar_url": "https://lh3.googleusercontent.com/photo"}
                                        ]
                                      },
                                      "last_active_token": {"jwt": "head.e30.sig"}
                                    }]
                                  }
                                }
                                """.trimIndent()
                        else -> 503 to """{"error":{"code":"offline","message":"offline"}}"""
                    }
                }
            val scope = CoroutineScope(SupervisorJob())
            try {
                val secrets = MemorySecrets()
                val store = AccountStore(testConfig, secrets, StubSigner(), StubCleanup(), scope, http)
                ProviderSignIn(store).signInWithGoogleToken("google-id-token")
                val user =
                    ClerkUser(
                        id = "user_1",
                        firstName = "Kishore",
                        lastName = "Gunalan",
                        hasImage = false,
                        externalAccounts =
                            listOf(
                                ClerkExternalAccount("oauth_apple", updatedAt = 1000L),
                                ClerkExternalAccount(
                                    "oauth_google",
                                    updatedAt = 2000L,
                                    avatarUrl = "https://lh3.googleusercontent.com/photo",
                                ),
                            ),
                    )
                val explicit = AccountProfile.of(user, signedInWith = "Google")
                assertEquals("Google", explicit.providerName)
                assertEquals("https://lh3.googleusercontent.com/photo", explicit.imageUrl)
                val inferred = AccountProfile.of(user, signedInWith = null)
                assertEquals("Google", inferred.providerName)
                val email = AccountProfile.of(user, signedInWith = "email")
                assertEquals(null, email.providerName)
            } finally {
                scope.cancel()
            }
        }
}
