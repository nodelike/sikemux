package com.nodelike.sikemux.auth

import com.nodelike.sikemux.core.AuthMode
import com.nodelike.sikemux.core.OidcAuthConfig
import com.nodelike.sikemux.core.OidcProviderKind
import com.nodelike.sikemux.core.ServerId
import kotlinx.coroutines.runBlocking
import okhttp3.HttpUrl.Companion.toHttpUrl
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Protocol
import okhttp3.Response
import okhttp3.ResponseBody.Companion.toResponseBody
import okio.Buffer
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class OidcPkceAndSessionTest {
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

    @Test
    fun pkceChallengeMatchesRfc7636S256TestVector() {
        val verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"
        val expected = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        assertEquals(expected, PkceChallenge.challengeFor(verifier))

        val generated = PkceChallenge.generate()
        assertTrue(generated.verifier.length >= 43)
        assertEquals(PkceChallenge.challengeFor(generated.verifier), generated.challenge)
        assertFalse(generated.verifier.contains('='))
        assertFalse(generated.challenge.contains('='))
    }

    @Test
    fun authorizeUrlAndCallbackParsingValidateState() {
        val oidc =
            OidcAuthConfig(
                providerKind = OidcProviderKind.Microsoft,
                label = "Microsoft Entra ID",
                authorizeUrl = "/v1/auth/oidc/start",
                mobileExchangeUrl = "/v1/auth/oidc/mobile/exchange",
            )
        val pkce = PkceChallenge(verifier = "v1", challenge = "ch1", state = "state-xyz")
        val url =
            OidcPkce.buildAuthorizeUrl(
                oidc = oidc,
                apiOrigin = "https://sikemux.fernhill.example",
                redirectUri = "sikemux://auth/oidc/callback",
                pkce = pkce,
                prompt = "select_account",
            ).toHttpUrl()

        assertEquals("https", url.scheme)
        assertEquals("sikemux.fernhill.example", url.host)
        assertEquals("/v1/auth/oidc/start", url.encodedPath)
        assertEquals("mobile", url.queryParameter("flow"))
        assertEquals("sikemux://auth/oidc/callback", url.queryParameter("redirect_uri"))
        assertEquals("state-xyz", url.queryParameter("state"))
        assertEquals("ch1", url.queryParameter("code_challenge"))
        assertEquals("S256", url.queryParameter("code_challenge_method"))
        assertEquals("select_account", url.queryParameter("prompt"))

        assertEquals(
            OidcCallbackResult.Success(code = "auth-code-123", state = "state-xyz"),
            OidcPkce.parseCallback(
                "sikemux://auth/oidc/callback?code=auth-code-123&state=state-xyz",
                expectedScheme = "sikemux",
                expectedState = "state-xyz",
            ),
        )
        assertEquals(
            OidcCallbackResult.StateMismatch,
            OidcPkce.parseCallback(
                "sikemux://auth/oidc/callback?code=auth-code-123&state=wrong-state",
                expectedScheme = "sikemux",
                expectedState = "state-xyz",
            ),
        )
        assertEquals(
            OidcCallbackResult.Error(code = "access_denied", description = "User cancelled"),
            OidcPkce.parseCallback(
                "sikemux://auth/oidc/callback?error=access_denied&error_description=User+cancelled",
                expectedScheme = "sikemux",
                expectedState = "state-xyz",
            ),
        )
        assertNull(
            OidcPkce.parseCallback(
                "https://sikemux.fernhill.example/auth/oidc/callback?code=abc&state=state-xyz",
                expectedScheme = "sikemux",
                expectedState = "state-xyz",
            ),
        )
    }

    @Test
    fun exchangesCodeRefreshesBeforeExpiryAndLogsOut() =
        runBlocking {
            val secrets = MemorySecrets()
            var nowMs = 1_700_000_000_000L
            val seenPaths = mutableListOf<String>()
            val seenBodies = mutableListOf<String>()
            val http =
                OkHttpClient
                    .Builder()
                    .addInterceptor { chain ->
                        val req = chain.request()
                        seenPaths += req.url.encodedPath
                        seenBodies += Buffer().also { req.body?.writeTo(it) }.readUtf8()
                        val body =
                            when (req.url.encodedPath) {
                                "/v1/auth/oidc/mobile/exchange" ->
                                    """
                                    {
                                      "accessToken": "tok-initial",
                                      "expiresAt": 1700000120,
                                      "refreshToken": "ref-1",
                                      "refreshExpiresAt": 1701209720,
                                      "sessionId": "sess_1",
                                      "sessionCreatedAt": "2026-12-24T00:00:00Z",
                                      "user": {
                                        "id": "usr_fernhill",
                                        "name": "Alex",
                                        "email": "alex@fernhill.example",
                                        "avatarUrl": "https://sikemux.fernhill.example/a.png"
                                      }
                                    }
                                    """.trimIndent()
                                "/v1/auth/oidc/refresh" ->
                                    """
                                    {
                                      "accessToken": "tok-refreshed",
                                      "refreshToken": "ref-2",
                                      "expiresIn": 3600
                                    }
                                    """.trimIndent()
                                else -> """{"ok":true}"""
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

            val serverId = requireNotNull(ServerId.fromOrigin("https://sikemux.fernhill.example"))
            val config =
                AccountConfig(
                    clerkPublishableKey = "",
                    apiUrl = "https://sikemux.fernhill.example",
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
            val client = OidcSessionClient(config, secrets, http, now = { nowMs })

            val session =
                client.exchangeCode(
                    code = "code-abc",
                    codeVerifier = "verifier-xyz",
                    redirectUri = "sikemux://auth/oidc/callback",
                )
            assertEquals("tok-initial", session.accessToken)
            assertEquals("usr_fernhill", session.user.id)
            assertEquals("tok-initial", client.token())
            assertTrue(secrets.values.keys.single().contains(serverId.value))
            assertTrue(seenBodies.first().contains("verifier-xyz"))

            // Advance within 30s refresh margin -> triggers proactive refresh
            nowMs += 100_000L
            assertEquals("tok-refreshed", client.token())
            assertEquals(listOf("/v1/auth/oidc/mobile/exchange", "/v1/auth/oidc/refresh"), seenPaths)

            client.logout()
            assertNull(client.savedSession())
            assertTrue(secrets.values.isEmpty())
            assertEquals("/v1/auth/oidc/logout", seenPaths.last())
        }
}
