package com.nodelike.sikemux.core

import androidx.compose.runtime.Immutable
import kotlinx.serialization.Serializable
import java.net.URI
import java.net.URLDecoder
import java.security.MessageDigest

@Immutable
@Serializable
@JvmInline
value class ServerId(
    val value: String,
) {
    val isCloud: Boolean
        get() = value == CLOUD_VALUE

    companion object {
        const val CLOUD_VALUE = "cloud"
        const val CLOUD_ORIGIN = "https://api.sikemux.com"
        val CLOUD = ServerId(CLOUD_VALUE)

        private val LOOPBACK_HOSTS = setOf("127.0.0.1", "localhost", "::1", "[::1]", "10.0.2.2")
        private const val SHA256_PREFIX_BYTES = 8

        /**
         * Canonicalizes a Sikemux server origin to lowercase `scheme://host[:port]` with default ports
         * and trailing slashes removed. Rejects non-HTTPS (except loopback), credentials, paths, queries,
         * and fragments.
         */
        fun canonicalOrigin(raw: String): String? {
            val trimmed = raw.trim()
            val uri = trimmed.takeIf { it.isNotEmpty() }?.let { runCatching { URI(it) }.getOrNull() }
            return uri?.let(::formatValidOrigin)
        }

        private fun formatValidOrigin(uri: URI): String? {
            val scheme = uri.scheme?.lowercase() ?: return null
            val rawHost = uri.host?.lowercase()?.takeIf { it.isNotBlank() } ?: return null
            if (!isAllowedScheme(scheme, rawHost) || !hasCleanOriginParts(uri)) return null
            val host = if (rawHost.contains(':') && !rawHost.startsWith("[")) "[$rawHost]" else rawHost
            val port = uri.port
            if (port == 0) return null
            val isDefaultPort = (scheme == "https" && port == 443) || (scheme == "http" && port == 80)
            return if (port > 0 && !isDefaultPort) "$scheme://$host:$port" else "$scheme://$host"
        }

        private fun hasCleanOriginParts(uri: URI): Boolean {
            val path = uri.rawPath.orEmpty()
            val cleanPath = path.isEmpty() || path == "/"
            val noUserInfo = uri.rawUserInfo == null && uri.rawAuthority?.contains('@') != true
            return cleanPath && noUserInfo && uri.rawQuery == null && uri.rawFragment == null
        }

        fun fromOrigin(
            rawOrigin: String,
            defaultCloudOrigin: String = CLOUD_ORIGIN,
        ): ServerId? {
            val canonical = canonicalOrigin(rawOrigin) ?: return null
            val defaultCanonical = canonicalOrigin(defaultCloudOrigin)
            if (canonical == CLOUD_ORIGIN || (defaultCanonical != null && canonical == defaultCanonical)) {
                return CLOUD
            }
            val digest = MessageDigest.getInstance("SHA-256").digest(canonical.toByteArray(Charsets.UTF_8))
            val hex = digest.take(SHA256_PREFIX_BYTES).joinToString("") { "%02x".format(it) }
            return ServerId("srv_$hex")
        }

        private fun isAllowedScheme(
            scheme: String,
            host: String,
        ): Boolean =
            when (scheme) {
                "https" -> true
                "http" -> host in LOOPBACK_HOSTS
                else -> false
            }
    }
}

@Immutable
data class ServerInvite(
    val origin: String,
    val serverId: ServerId,
    val suggestedName: String? = null,
)

object ServerInviteUri {
    private val ALLOWED_SCHEMES = setOf("sikemux", "sikemux-dev")

    /**
     * Parses `sikemux://server?url=<encoded-https-url>[&name=<label>]`, validating the target origin
     * and rejecting unsafe schemes (`javascript:`, `file:`, non-loopback `http:`, embedded credentials).
     */
    fun parse(
        raw: String,
        defaultCloudOrigin: String = ServerId.CLOUD_ORIGIN,
    ): ServerInvite? {
        val uri = raw.trim().takeIf { it.isNotEmpty() }?.let { runCatching { URI(it) }.getOrNull() } ?: return null
        val isServerLink =
            uri.scheme?.lowercase() in ALLOWED_SCHEMES &&
                uri.host?.lowercase() == "server"
        if (!isServerLink) return null
        val query = parseQuery(uri.rawQuery)
        val canonical = query["url"]?.trim()?.takeIf { it.isNotEmpty() }?.let(ServerId::canonicalOrigin)
        val serverId = canonical?.let { ServerId.fromOrigin(it, defaultCloudOrigin) }
        val name = query["name"]?.trim()?.takeIf { it.isNotEmpty() }
        return if (canonical != null && serverId != null) {
            ServerInvite(origin = canonical, serverId = serverId, suggestedName = name)
        } else {
            null
        }
    }

    /** Extracts and validates an optional `?server=<origin>` query parameter from any deep link. */
    fun extractServerOrigin(rawQuery: String?): String? {
        val rawServer = parseQuery(rawQuery)["server"]?.trim()?.takeIf { it.isNotEmpty() } ?: return null
        return ServerId.canonicalOrigin(rawServer)
    }

    private fun parseQuery(rawQuery: String?): Map<String, String> {
        if (rawQuery.isNullOrBlank()) return emptyMap()
        val result = LinkedHashMap<String, String>()
        for (pair in rawQuery.split('&')) {
            val eq = pair.indexOf('=')
            if (pair.isNotBlank() && eq > 0) {
                val key = decodeComponent(pair.substring(0, eq))
                val value = decodeComponent(pair.substring(eq + 1))
                result[key] = value
            }
        }
        return result
    }

    private fun decodeComponent(value: String): String =
        runCatching { URLDecoder.decode(value, "UTF-8") }.getOrDefault(value)
}

@Immutable
data class OrgJoinInvite(
    val token: String,
    val serverOrigin: String? = null,
    val serverId: ServerId = ServerId.CLOUD,
) {
    fun rpcServerOrigin(targetServerId: ServerId = serverId): String? =
        if (targetServerId.isCloud) ServerId.CLOUD_ORIGIN else serverOrigin
}

@Immutable
sealed interface OrgJoinParseResult {
    @Immutable
    data class Valid(
        val invite: OrgJoinInvite,
    ) : OrgJoinParseResult

    data object InvalidServer : OrgJoinParseResult

    data object InvalidToken : OrgJoinParseResult
}

object OrgJoinUri {
    private val ALLOWED_SCHEMES = setOf("sikemux", "sikemux-dev")
    private const val TOKEN_LENGTH = 43

    /**
     * Parses `sikemux://join[?server=<encoded-origin>]#<token>` (or `?token=<token>`).
     * Returns `null` when [raw] is not a join link; returns [OrgJoinParseResult.InvalidServer]
     * whenever `?server=` is present but malformed/insecure/conflicting so a self-hosted invite
     * never silently falls back to Cloud.
     */
    fun parse(
        raw: String,
        defaultCloudOrigin: String = ServerId.CLOUD_ORIGIN,
    ): OrgJoinParseResult? {
        val uri = raw.trim().takeIf { it.isNotEmpty() }?.let { runCatching { URI(it) }.getOrNull() } ?: return null
        val isJoinLink =
            uri.scheme?.lowercase() in ALLOWED_SCHEMES &&
                uri.host?.lowercase() == "join"
        if (!isJoinLink) return null

        val params = parseQueryPairs(uri.rawQuery)
        val canonicalServer = parseServerParam(params) ?: return OrgJoinParseResult.InvalidServer
        val token = extractToken(uri.fragment, params) ?: return OrgJoinParseResult.InvalidToken
        val origin = canonicalServer.origin
        val serverId =
            if (origin != null) {
                ServerId.fromOrigin(origin, defaultCloudOrigin) ?: return OrgJoinParseResult.InvalidServer
            } else {
                ServerId.CLOUD
            }
        val normalizedOrigin = if (serverId.isCloud) null else origin
        return OrgJoinParseResult.Valid(
            OrgJoinInvite(token = token, serverOrigin = normalizedOrigin, serverId = serverId),
        )
    }

    fun isValidInviteToken(token: String): Boolean =
        token.length == TOKEN_LENGTH &&
            token.all { ch ->
                ch in '0'..'9' || ch in 'A'..'Z' || ch in 'a'..'z' || ch == '-' || ch == '_'
            }

    private data class ParsedServerParam(
        val origin: String?,
    )

    private fun parseServerParam(params: List<Pair<String, String>>): ParsedServerParam? {
        var resolved: String? = null
        for ((key, value) in params) {
            if (key != "server") continue
            val canonical = value.trim().takeIf { it.isNotEmpty() }?.let(ServerId::canonicalOrigin) ?: return null
            if (resolved != null && resolved != canonical) return null
            resolved = canonical
        }
        return ParsedServerParam(resolved)
    }

    private fun extractToken(
        fragment: String?,
        params: List<Pair<String, String>>,
    ): String? {
        val fromFragment = fragment?.takeIf { it.isNotEmpty() }
        val fromQuery = params.firstOrNull { it.first == "token" }?.second?.takeIf { it.isNotEmpty() }
        val candidate = fromFragment ?: fromQuery ?: return null
        return candidate.takeIf(::isValidInviteToken)
    }

    private fun parseQueryPairs(rawQuery: String?): List<Pair<String, String>> {
        if (rawQuery.isNullOrBlank()) return emptyList()
        val pairs = ArrayList<Pair<String, String>>()
        for (segment in rawQuery.split('&')) {
            if (segment.isBlank()) continue
            val eq = segment.indexOf('=')
            val key = decodeComponent(if (eq >= 0) segment.substring(0, eq) else segment)
            val value = if (eq >= 0) decodeComponent(segment.substring(eq + 1)) else ""
            pairs.add(key to value)
        }
        return pairs
    }

    private fun decodeComponent(value: String): String =
        runCatching { URLDecoder.decode(value, "UTF-8") }.getOrDefault(value)
}
