package com.nodelike.sikemux.core

import androidx.compose.runtime.Immutable
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.SerializationException
import okhttp3.HttpUrl.Companion.toHttpUrlOrNull
import okhttp3.OkHttpClient
import okhttp3.Request
import java.io.IOException

@Immutable
@Serializable
enum class AuthMode {
    @SerialName("clerk")
    Clerk,

    @SerialName("oidc")
    Oidc,

    @SerialName("unknown")
    Unknown,
}

@Immutable
@Serializable
enum class OidcProviderKind {
    @SerialName("microsoft")
    Microsoft,

    @SerialName("google")
    Google,

    @SerialName("okta")
    Okta,

    @SerialName("aws_idc")
    AwsIdc,

    @SerialName("keycloak")
    Keycloak,

    @SerialName("oidc")
    Oidc,

    @SerialName("unknown")
    Unknown,
}

@Immutable
@Serializable
enum class PushMode {
    @SerialName("cloud")
    Cloud,

    @SerialName("none")
    None,

    @SerialName("blind_proxy")
    BlindProxy,

    @SerialName("unknown")
    Unknown,
}

@Immutable
@Serializable
data class ClerkAuthConfig(
    val issuer: String = "",
    val frontendApi: String? = null,
    val publishableKey: String = "",
    val signInUrl: String? = null,
    val signUpUrl: String? = null,
    val macClientId: String = "",
    val authorizeUrl: String = "",
    val macAuthorizeUrl: String? = null,
    val scopes: List<String> = emptyList(),
)

@Immutable
@Serializable
data class OidcAuthConfig(
    val providerKind: OidcProviderKind = OidcProviderKind.Oidc,
    val label: String = "SSO",
    val icon: String = "sso",
    val issuer: String = "",
    val clientId: String = "",
    val authorizationEndpoint: String? = null,
    val tokenEndpoint: String? = null,
    val scopes: List<String> = listOf("openid", "profile", "email"),
    val authorizeUrl: String = "/v1/auth/oidc/start",
    val exchangeUrl: String? = null,
    val macExchangeUrl: String? = null,
    val mobileExchangeUrl: String? = null,
    val refreshUrl: String? = null,
    val logoutUrl: String? = null,
    val pkceRequired: Boolean = true,
) {
    fun resolvedAuthorizeUrl(apiOrigin: String): String =
        resolveEndpointUrl(authorizeUrl, apiOrigin, "/v1/auth/oidc/start")

    fun resolvedMobileExchangeUrl(apiOrigin: String): String =
        resolveEndpointUrl(mobileExchangeUrl, apiOrigin, "/v1/auth/oidc/mobile/exchange")

    fun resolvedRefreshUrl(apiOrigin: String): String =
        resolveEndpointUrl(refreshUrl, apiOrigin, "/v1/auth/oidc/refresh")

    fun resolvedLogoutUrl(apiOrigin: String): String = resolveEndpointUrl(logoutUrl, apiOrigin, "/v1/auth/oidc/logout")

    /** Whether every step of signing in, and every token, stays with the server that asked for it. */
    fun staysOn(apiOrigin: String): Boolean =
        listOf(
            resolvedAuthorizeUrl(apiOrigin),
            resolvedMobileExchangeUrl(apiOrigin),
            resolvedRefreshUrl(apiOrigin),
            resolvedLogoutUrl(apiOrigin),
        ).all { url ->
            url.toHttpUrlOrNull()?.resolve("/")?.let { ServerId.canonicalOrigin(it.toString()) } == apiOrigin
        }
}

@Immutable
@Serializable
data class PushConfig(
    val mode: PushMode = PushMode.Cloud,
    val relayAllowed: Boolean = true,
) {
    val enabled: Boolean
        get() = mode != PushMode.None
}

@Immutable
@Serializable
data class AuthConfig(
    val schemaVersion: Int = 1,
    val serverName: String? = null,
    val iconUrl: String? = null,
    val provider: AuthMode = AuthMode.Clerk,
    val authMode: AuthMode? = null,
    val apiOrigin: String? = null,
    val appOrigin: String? = null,
    val allowedDomains: List<String> = emptyList(),
    val clerk: ClerkAuthConfig? = null,
    val oidc: OidcAuthConfig? = null,
    val network: WireNetwork? = null,
    val push: PushConfig? = null,
    val features: List<String> = emptyList(),
    val policyPublicKey: String? = null,
    val policyKeyId: String? = null,
) {
    val effectiveAuthMode: AuthMode
        get() = authMode ?: provider

    val effectivePush: PushConfig
        get() = push ?: PushConfig(mode = PushMode.Cloud, relayAllowed = true)

    fun displayName(fallbackOrigin: String): String =
        serverName?.takeIf { it.isNotBlank() }
            ?: runCatching { java.net.URI(fallbackOrigin).host }.getOrNull()?.takeIf { it.isNotBlank() }
            ?: fallbackOrigin
}

@Immutable
@Serializable
data class WellKnownServerConfig(
    val apiOrigin: String,
    val serverName: String? = null,
    val iconUrl: String? = null,
    val authMode: AuthMode? = null,
)

@Immutable
data class DiscoveredServer(
    val origin: String,
    val serverId: ServerId,
    val config: AuthConfig,
)

class ServerDiscoveryException(
    override val message: String,
    val statusCode: Int? = null,
    /** The server answered, but what it says about itself is not safe to follow. */
    val refused: Boolean = false,
    cause: Throwable? = null,
) : Exception(message, cause)

class AuthConfigDiscovery(
    private val httpClient: OkHttpClient,
    private val defaultCloudOrigin: String = ServerId.CLOUD_ORIGIN,
    private val ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
) {
    suspend fun discover(input: String): DiscoveredServer {
        val trimmed = input.trim()
        if (trimmed.isEmpty()) fail("Enter a server URL or work email.")

        ServerInviteUri.parse(trimmed, defaultCloudOrigin)?.let { invite ->
            return fetchServerConfig(invite.origin)
        }

        if (trimmed.contains('@') && !trimmed.contains("://")) {
            val domain = extractEmailDomain(trimmed) ?: fail("Enter a valid work email address.")
            return discoverByDomain(domain)
        }

        val withScheme = if (trimmed.contains("://")) trimmed else "https://$trimmed"
        val canonical = ServerId.canonicalOrigin(withScheme) ?: fail("Enter a valid HTTPS server URL.")

        return try {
            fetchServerConfig(canonical)
        } catch (primaryError: ServerDiscoveryException) {
            if (!trimmed.contains("://") && !trimmed.contains(':') && !trimmed.contains('/')) {
                runCatching { discoverByDomain(trimmed.lowercase()) }.getOrElse { throw primaryError }
            } else {
                throw primaryError
            }
        }
    }

    suspend fun discoverByDomain(domainOrEmail: String): DiscoveredServer {
        val domain =
            if (domainOrEmail.contains('@')) {
                extractEmailDomain(domainOrEmail)
            } else {
                domainOrEmail.trim().lowercase().takeIf { DOMAIN_REGEX.matches(it) }
            } ?: fail("Invalid company domain.")

        val wellKnownUrl = "https://$domain/.well-known/sikemux-server.json"
        val body = executeGet(wellKnownUrl, "No Sikemux server found for $domain.")
        val wellKnown =
            try {
                WireJson.decodeFromString(WellKnownServerConfig.serializer(), body)
            } catch (error: SerializationException) {
                fail("Server discovery record for $domain is invalid.", error)
            }
        val origin =
            ServerId.canonicalOrigin(wellKnown.apiOrigin)
                ?: fail("Discovery record for $domain returned an invalid server URL.")
        return fetchServerConfig(origin)
    }

    suspend fun fetchServerConfig(rawOrigin: String): DiscoveredServer {
        val canonical =
            ServerId.canonicalOrigin(rawOrigin)
                ?: fail("Invalid server URL: must be HTTPS (or localhost).")
        val asked = readServerConfig(canonical)
        // Only a server itself may say how to sign in to it, so the address it names has to agree.
        val found = if (asked.origin == canonical) asked else readServerConfig(asked.origin)
        if (found.origin != asked.origin) {
            refuse("${addressOf(canonical)} gives a different address for itself. Ask your admin for the right one.")
        }
        if (found.config.oidc?.staysOn(found.origin) == false) {
            refuse("${addressOf(found.origin)} sends sign-in to another address, so it isn't safe to use.")
        }
        return found
    }

    private suspend fun readServerConfig(canonical: String): DiscoveredServer {
        val body = executeGet("$canonical/v1/auth/config", "Could not reach Sikemux server at $canonical.")
        val config =
            try {
                WireJson.decodeFromString(AuthConfig.serializer(), body)
            } catch (error: SerializationException) {
                fail("Server at $canonical returned an unreadable auth config.", error)
            }
        val advertisedOrigin = config.apiOrigin?.let(ServerId::canonicalOrigin) ?: canonical
        val serverId =
            ServerId.fromOrigin(advertisedOrigin, defaultCloudOrigin)
                ?: fail("Invalid server origin advertised by $canonical.")
        return DiscoveredServer(origin = advertisedOrigin, serverId = serverId, config = config)
    }

    private fun fail(
        message: String,
        cause: Throwable? = null,
    ): Nothing = throw ServerDiscoveryException(message, cause = cause)

    private fun refuse(message: String): Nothing = throw ServerDiscoveryException(message, refused = true)

    private suspend fun executeGet(
        url: String,
        notFoundMessage: String,
    ): String =
        withContext(ioDispatcher) {
            val request =
                Request
                    .Builder()
                    .url(url)
                    .get()
                    .header("Accept", "application/json")
                    .build()
            try {
                httpClient.newCall(request).execute().use { response ->
                    val text = response.body?.string().orEmpty()
                    if (response.code == HTTP_NOT_FOUND) {
                        throw ServerDiscoveryException(notFoundMessage, statusCode = response.code)
                    }
                    if (!response.isSuccessful) {
                        throw ServerDiscoveryException(
                            "Server returned HTTP ${response.code}.",
                            statusCode = response.code,
                        )
                    }
                    text
                }
            } catch (error: ServerDiscoveryException) {
                throw error
            } catch (error: IOException) {
                throw ServerDiscoveryException("Can't reach server. Check the URL and network.", cause = error)
            }
        }

    companion object {
        private const val HTTP_NOT_FOUND = 404
        private val DOMAIN_REGEX =
            Regex("""^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?(?:\.[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?)+$""")

        fun extractEmailDomain(email: String): String? {
            val parts = email.trim().split('@')
            if (parts.size != 2 || parts[0].isBlank()) return null
            val domain = parts[1].trim().lowercase()
            return domain.takeIf { DOMAIN_REGEX.matches(it) }
        }
    }
}

private fun addressOf(origin: String): String = origin.substringAfter("://")

private fun resolveEndpointUrl(
    configured: String?,
    apiOrigin: String,
    defaultPath: String,
): String {
    val raw = configured?.trim()?.takeIf { it.isNotEmpty() } ?: defaultPath
    if (raw.startsWith("https://") || raw.startsWith("http://")) return raw
    val base = apiOrigin.trimEnd('/')
    val path = if (raw.startsWith("/")) raw else "/$raw"
    return base + path
}
