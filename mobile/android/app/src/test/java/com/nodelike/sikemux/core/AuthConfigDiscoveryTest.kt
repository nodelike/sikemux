package com.nodelike.sikemux.core

import kotlinx.coroutines.runBlocking
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Protocol
import okhttp3.Response
import okhttp3.ResponseBody.Companion.toResponseBody
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertThrows
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class AuthConfigDiscoveryTest {
    private val jsonMedia = "application/json".toMediaType()

    @Test
    fun decodesCloudClerkAuthConfig() =
        runBlocking {
            val payload =
                """
                {
                  "schemaVersion": 1,
                  "serverName": "Sikemux Cloud",
                  "provider": "clerk",
                  "authMode": "clerk",
                  "apiOrigin": "https://api.sikemux.com",
                  "appOrigin": "https://app.sikemux.com",
                  "clerk": {
                    "issuer": "https://clerk.sikemux.com",
                    "publishableKey": "pk_live_example",
                    "macClientId": "mac_client",
                    "authorizeUrl": "https://clerk.sikemux.com/oauth/authorize",
                    "scopes": ["openid", "profile", "email"]
                  },
                  "network": {
                    "relays": [{"url": "https://relay.sikemux.com", "region": "global"}]
                  },
                  "push": {"mode": "cloud", "relayAllowed": true},
                  "features": ["orgs", "stash"]
                }
                """.trimIndent()
            val client = stubClient(mapOf("https://api.sikemux.com/v1/auth/config" to (200 to payload)))
            val discovered = AuthConfigDiscovery(client).fetchServerConfig("https://api.sikemux.com")

            assertEquals(ServerId.CLOUD, discovered.serverId)
            assertEquals("https://api.sikemux.com", discovered.origin)
            assertEquals(AuthMode.Clerk, discovered.config.effectiveAuthMode)
            assertEquals("Sikemux Cloud", discovered.config.serverName)
            assertEquals("pk_live_example", discovered.config.clerk?.publishableKey)
            assertEquals(PushMode.Cloud, discovered.config.effectivePush.mode)
            assertTrue(discovered.config.effectivePush.enabled)
            assertEquals(listOf("orgs", "stash"), discovered.config.features)
            assertEquals(1, discovered.config.network?.relays?.size)
        }

    @Test
    fun decodesSelfHostedOidcAuthConfigAndResolvesEndpoints() =
        runBlocking {
            val payload =
                """
                {
                  "schemaVersion": 1,
                  "serverName": "Fernhill",
                  "iconUrl": "https://sikemux.fernhill.example/icon.png",
                  "provider": "oidc",
                  "authMode": "oidc",
                  "apiOrigin": "https://sikemux.fernhill.example",
                  "appOrigin": "https://sikemux.fernhill.example",
                  "allowedDomains": ["fernhill.example"],
                  "oidc": {
                    "providerKind": "microsoft",
                    "label": "Microsoft Entra ID",
                    "icon": "microsoft",
                    "issuer": "https://login.microsoftonline.com/tenant/v2.0",
                    "clientId": "entra-client-id",
                    "authorizationEndpoint": "https://login.microsoftonline.com/tenant/oauth2/v2.0/authorize",
                    "tokenEndpoint": "https://login.microsoftonline.com/tenant/oauth2/v2.0/token",
                    "scopes": ["openid", "profile", "email", "offline_access"],
                    "authorizeUrl": "/v1/auth/oidc/start",
                    "exchangeUrl": "/v1/auth/oidc/exchange",
                    "mobileExchangeUrl": "/v1/auth/oidc/mobile/exchange",
                    "refreshUrl": "/v1/auth/oidc/refresh",
                    "logoutUrl": "/v1/auth/oidc/logout",
                    "pkceRequired": true
                  },
                  "network": {
                    "relays": [{"url": "https://relay.fernhill.example", "region": "in-blr"}]
                  },
                  "push": {"mode": "none", "relayAllowed": false},
                  "features": ["oidc", "zero_egress"]
                }
                """.trimIndent()
            val client = stubClient(mapOf("https://sikemux.fernhill.example/v1/auth/config" to (200 to payload)))
            val discovered = AuthConfigDiscovery(client).discover("https://sikemux.fernhill.example/")

            assertFalse(discovered.serverId.isCloud)
            assertEquals("Fernhill", discovered.config.displayName(discovered.origin))
            assertEquals(AuthMode.Oidc, discovered.config.effectiveAuthMode)
            assertEquals(PushMode.None, discovered.config.effectivePush.mode)
            assertFalse(discovered.config.effectivePush.enabled)
            val oidc = requireNotNull(discovered.config.oidc)
            assertEquals(OidcProviderKind.Microsoft, oidc.providerKind)
            assertEquals("Microsoft Entra ID", oidc.label)
            assertEquals(
                "https://sikemux.fernhill.example/v1/auth/oidc/start",
                oidc.resolvedAuthorizeUrl(discovered.origin),
            )
            assertEquals(
                "https://sikemux.fernhill.example/v1/auth/oidc/mobile/exchange",
                oidc.resolvedMobileExchangeUrl(discovered.origin),
            )
            assertEquals(
                "https://sikemux.fernhill.example/v1/auth/oidc/refresh",
                oidc.resolvedRefreshUrl(discovered.origin),
            )
            assertEquals(
                "https://sikemux.fernhill.example/v1/auth/oidc/logout",
                oidc.resolvedLogoutUrl(discovered.origin),
            )
        }

    @Test
    fun discoversServerViaEmailDomainWellKnownRecord() =
        runBlocking {
            val wellKnown = """{"apiOrigin":"https://sikemux.fernhill.example","serverName":"Fernhill"}"""
            val authConfig =
                """
                {
                  "provider": "oidc",
                  "apiOrigin": "https://sikemux.fernhill.example",
                  "appOrigin": "https://sikemux.fernhill.example",
                  "serverName": "Fernhill"
                }
                """.trimIndent()
            val client =
                stubClient(
                    mapOf(
                        "https://fernhill.example/.well-known/sikemux-server.json" to (200 to wellKnown),
                        "https://sikemux.fernhill.example/v1/auth/config" to (200 to authConfig),
                    ),
                )
            val discovered = AuthConfigDiscovery(client).discover("alex@fernhill.example")
            assertEquals("https://sikemux.fernhill.example", discovered.origin)
            assertEquals(AuthMode.Oidc, discovered.config.effectiveAuthMode)
            assertEquals("Fernhill", discovered.config.serverName)
        }

    @Test
    fun rejectsUnsafeDiscoveryInputs() {
        val discovery = AuthConfigDiscovery(stubClient(emptyMap()))
        assertThrows(ServerDiscoveryException::class.java) {
            runBlocking { discovery.fetchServerConfig("http://insecure.example.com") }
        }
        assertThrows(ServerDiscoveryException::class.java) {
            runBlocking { discovery.discover("   ") }
        }
    }

    private fun stubClient(responses: Map<String, Pair<Int, String>>): OkHttpClient =
        OkHttpClient
            .Builder()
            .addInterceptor { chain ->
                val url = chain.request().url.toString()
                val (code, body) = responses[url] ?: (404 to """{"error":{"message":"not found"}}""")
                Response
                    .Builder()
                    .request(chain.request())
                    .protocol(Protocol.HTTP_1_1)
                    .code(code)
                    .message(if (code in 200..299) "OK" else "Error")
                    .body(body.toResponseBody(jsonMedia))
                    .build()
            }.build()
}
