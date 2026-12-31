package com.nodelike.sikemux.auth

import com.nodelike.sikemux.core.OidcAuthConfig
import com.nodelike.sikemux.core.ServerId
import kotlinx.serialization.Serializable
import okhttp3.HttpUrl.Companion.toHttpUrlOrNull
import java.net.URI
import java.net.URLDecoder
import java.nio.charset.StandardCharsets
import java.security.MessageDigest
import java.security.SecureRandom
import java.util.Base64

data class PkceChallenge(
    val verifier: String,
    val challenge: String,
    val state: String,
) {
    companion object {
        private const val VERIFIER_BYTES = 32
        private const val STATE_BYTES = 24
        private val RANDOM = SecureRandom()

        fun generate(): PkceChallenge {
            val verifierBytes = ByteArray(VERIFIER_BYTES).also(RANDOM::nextBytes)
            val stateBytes = ByteArray(STATE_BYTES).also(RANDOM::nextBytes)
            val verifier = base64UrlNoPadding(verifierBytes)
            val state = base64UrlNoPadding(stateBytes)
            return PkceChallenge(
                verifier = verifier,
                challenge = challengeFor(verifier),
                state = state,
            )
        }

        fun challengeFor(verifier: String): String {
            val digest = MessageDigest.getInstance("SHA-256").digest(verifier.toByteArray(StandardCharsets.US_ASCII))
            return base64UrlNoPadding(digest)
        }

        private fun base64UrlNoPadding(bytes: ByteArray): String =
            Base64.getUrlEncoder().withoutPadding().encodeToString(bytes)
    }
}

sealed interface OidcCallbackResult {
    data class Success(
        val code: String,
        val state: String,
    ) : OidcCallbackResult

    data class Error(
        val code: String,
        val description: String?,
    ) : OidcCallbackResult

    data object StateMismatch : OidcCallbackResult

    data object OtherServer : OidcCallbackResult
}

object OidcPkce {
    const val CALLBACK_HOST = "auth"
    const val CALLBACK_PATH = "/oidc/callback"

    fun buildAuthorizeUrl(
        oidc: OidcAuthConfig,
        apiOrigin: String,
        redirectUri: String,
        pkce: PkceChallenge,
        prompt: String? = null,
    ): String {
        val base = oidc.resolvedAuthorizeUrl(apiOrigin)
        val parsed =
            base.toHttpUrlOrNull()
                ?: throw AccountProblem(null, "invalid_oidc_url", "Invalid OIDC authorize URL.")
        return parsed
            .newBuilder()
            .addQueryParameter("flow", "mobile")
            .addQueryParameter("redirect_uri", redirectUri)
            .addQueryParameter("state", pkce.state)
            .addQueryParameter("code_challenge", pkce.challenge)
            .addQueryParameter("code_challenge_method", "S256")
            .apply {
                if (!prompt.isNullOrBlank()) addQueryParameter("prompt", prompt)
            }.build()
            .toString()
    }

    fun isCallbackUri(
        uriString: String,
        expectedScheme: String,
    ): Boolean {
        val parsed = runCatching { URI(uriString) }.getOrNull() ?: return false
        return parsed.scheme.equals(expectedScheme, ignoreCase = true) &&
            parsed.host.equals(CALLBACK_HOST, ignoreCase = true) &&
            parsed.path?.trimEnd('/') == CALLBACK_PATH
    }

    fun parseCallback(
        uriString: String,
        expectedScheme: String,
        expectedState: String,
    ): OidcCallbackResult? {
        if (!isCallbackUri(uriString, expectedScheme)) return null
        val parsed = runCatching { URI(uriString) }.getOrNull() ?: return null
        val params = parseQueryParams(parsed.rawQuery.orEmpty())
        val error = params["error"]?.takeIf { it.isNotBlank() }
        if (error != null) {
            return OidcCallbackResult.Error(
                code = error,
                description = params["error_description"]?.takeIf { it.isNotBlank() },
            )
        }
        val state = params["state"]?.takeIf { it.isNotBlank() }
        if (state == null || state != expectedState) return OidcCallbackResult.StateMismatch
        val code =
            params["code"]?.takeIf { it.isNotBlank() }
                ?: return OidcCallbackResult.Error("missing_code", "Authorization code was missing.")
        return OidcCallbackResult.Success(code = code, state = state)
    }

    /** Whether the server that sent the person back names itself as the one they went to (RFC 9207). */
    fun cameFrom(
        uriString: String,
        apiOrigin: String,
    ): Boolean {
        val rawQuery = runCatching { URI(uriString).rawQuery }.getOrNull().orEmpty()
        val issuer = parseQueryParams(rawQuery)["iss"]?.let(ServerId::canonicalOrigin)
        return issuer != null && issuer == ServerId.canonicalOrigin(apiOrigin)
    }

    private fun parseQueryParams(rawQuery: String): Map<String, String> {
        if (rawQuery.isBlank()) return emptyMap()
        val result = LinkedHashMap<String, String>()
        for (pair in rawQuery.split('&')) {
            if (pair.isBlank()) continue
            val idx = pair.indexOf('=')
            val key = decode(if (idx >= 0) pair.substring(0, idx) else pair)
            val value = if (idx >= 0) decode(pair.substring(idx + 1)) else ""
            if (key.isNotEmpty() && key !in result) result[key] = value
        }
        return result
    }

    private fun decode(raw: String): String =
        runCatching { URLDecoder.decode(raw, StandardCharsets.UTF_8.name()) }.getOrDefault(raw)
}

@Serializable
data class OidcUser(
    val id: String,
    val name: String? = null,
    val email: String? = null,
    val imageUrl: String? = null,
    val providerName: String? = null,
) {
    fun toAccountProfile(defaultProviderName: String? = null): AccountProfile =
        AccountProfile(
            userId = id,
            name = name?.takeIf { it.isNotBlank() } ?: email?.substringBefore('@'),
            imageUrl = imageUrl,
            providerName = providerName ?: defaultProviderName ?: "SSO",
            signsInWithApple = false,
        )
}

@Serializable
data class OidcSession(
    val accessToken: String,
    val refreshToken: String? = null,
    val expiresAtMs: Long? = null,
    val user: OidcUser,
    val expired: Boolean = false,
)
