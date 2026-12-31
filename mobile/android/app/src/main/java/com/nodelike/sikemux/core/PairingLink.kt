package com.nodelike.sikemux.core

import androidx.compose.runtime.Immutable
import java.net.URI
import java.net.URLDecoder

@Immutable
sealed interface PairingLink {
    data class HostPair(
        val core: String,
        val name: String? = null,
        val ticketJson: String? = null,
        val address: String? = null,
        val serverOrigin: String? = null,
    ) : PairingLink

    data class HostSignIn(
        val code: String?,
        val serverOrigin: String? = null,
    ) : PairingLink

    data class ShareChat(
        val shareId: String,
        val fragmentKey: String,
        val serverOrigin: String? = null,
    ) : PairingLink

    data class Server(
        val invite: ServerInvite,
    ) : PairingLink

    companion object {
        private val CORE_KEY_REGEX = Regex("""^[0-9a-fA-F]{64}$""")
        private val HOST_CODE_REGEX = Regex("""^[A-Z0-9]{4}-?[A-Z0-9]{4}$""")
        private val SHARE_ID_REGEX = Regex("""^[A-Za-z0-9_-]{1,128}$""")
        private val ALLOWED_SCHEMES = setOf("sikemux", "sikemux-dev", "https")
        private val CLOUD_WEB_ORIGINS =
            setOf(
                "https://sikemux.com",
                "https://www.sikemux.com",
                "https://app.sikemux.com",
                "https://api.sikemux.com",
            )

        fun parse(raw: String): PairingLink? {
            val trimmed = raw.trim()
            if (trimmed.isEmpty() || hasControlChars(trimmed)) return null
            val uri = runCatching { URI(trimmed) }.getOrNull() ?: return null
            val scheme = uri.scheme?.lowercase()
            val hasUserInfo = uri.rawUserInfo != null || uri.rawAuthority?.contains('@') == true
            if (scheme !in ALLOWED_SCHEMES || hasUserInfo) return null
            return parseValidated(trimmed, requireNotNull(scheme), uri)
        }

        private fun parseValidated(
            trimmed: String,
            scheme: String,
            uri: URI,
        ): PairingLink? {
            val implicitOrigin =
                if (scheme == "https") {
                    val httpsOrigin = extractHttpsOrigin(uri) ?: return null
                    httpsOrigin.takeUnless { it in CLOUD_WEB_ORIGINS }
                } else {
                    null
                }
            val segments = extractSegments(scheme, uri) ?: return null
            val params = parseQueryPairs(uri.rawQuery) ?: return null
            val serverOrigin = resolveServerOrigin(params, implicitOrigin) ?: return null
            val query = params.toMap()

            return when (segments.firstOrNull()?.lowercase()) {
                "server" -> parseServerInvite(trimmed, scheme, segments, query, serverOrigin.origin)
                "pair", "join" -> parsePair(segments, query, serverOrigin.origin)
                "device" -> parseDevicePairing(segments, query, serverOrigin.origin)
                "host-sign-in" -> parseHostSignIn(segments, query, serverOrigin.origin)
                "share" -> parseShare(segments, uri.rawFragment, serverOrigin.origin)
                "s" -> if (scheme == "https") parseShare(segments, uri.rawFragment, serverOrigin.origin) else null
                else -> null
            }
        }

        private data class ResolvedOrigin(
            val origin: String?,
        )

        private fun extractHttpsOrigin(uri: URI): String? {
            val rawHost = uri.host?.lowercase()?.takeIf { it.isNotBlank() } ?: return null
            val host = if (rawHost.contains(':') && !rawHost.startsWith("[")) "[$rawHost]" else rawHost
            val candidate = if (uri.port > 0) "https://$host:${uri.port}" else "https://$host"
            return ServerId.canonicalOrigin(candidate)
        }

        private fun extractSegments(
            scheme: String,
            uri: URI,
        ): List<String>? {
            val rawParts = mutableListOf<String>()
            if (scheme != "https") {
                val host = uri.host?.takeIf { it.isNotBlank() } ?: return null
                rawParts.add(host)
            }
            val rawPath = uri.rawPath.orEmpty()
            if (rawPath.isNotEmpty() && rawPath != "/") {
                val trimmedPath = rawPath.removePrefix("/").removeSuffix("/")
                for (part in trimmedPath.split('/')) {
                    if (part.isEmpty() || part == "." || part == "..") return null
                    val decoded = decodePathSegment(part) ?: return null
                    if (isUnsafeSegment(decoded)) return null
                    rawParts.add(decoded)
                }
            }
            return rawParts
        }

        private fun isUnsafeSegment(decoded: String): Boolean {
            if (decoded.isBlank() || hasControlChars(decoded)) return true
            return decoded.contains('/') || decoded.contains('\\')
        }

        private fun resolveServerOrigin(
            params: List<Pair<String, String>>,
            implicitOrigin: String?,
        ): ResolvedOrigin? {
            var explicit: String? = null
            for ((key, value) in params) {
                if (key != "server") continue
                val canonical = value.trim().takeIf { it.isNotEmpty() }?.let(ServerId::canonicalOrigin) ?: return null
                if (explicit != null && explicit != canonical) return null
                explicit = canonical
            }
            return ResolvedOrigin(explicit ?: implicitOrigin)
        }

        private fun parseServerInvite(
            raw: String,
            scheme: String,
            segments: List<String>,
            query: Map<String, String>,
            fallbackOrigin: String?,
        ): Server? {
            if (segments.size != 1) return null
            if (scheme != "https") return ServerInviteUri.parse(raw)?.let(PairingLink::Server)
            val explicitUrl = query["url"]
            val targetOrigin =
                if (explicitUrl != null) {
                    ServerId.canonicalOrigin(explicitUrl) ?: return null
                } else {
                    fallbackOrigin ?: return null
                }
            val serverId = ServerId.fromOrigin(targetOrigin) ?: return null
            val name = query["name"]?.trim()?.takeIf { it.isNotEmpty() && !hasControlChars(it) }
            return Server(ServerInvite(origin = targetOrigin, serverId = serverId, suggestedName = name))
        }

        private fun parsePair(
            segments: List<String>,
            query: Map<String, String>,
            serverOrigin: String?,
        ): HostPair? {
            if (segments.size > 2) return null
            val core = (segments.getOrNull(1) ?: query["core"] ?: query["host"])?.trim()?.lowercase()
            if (core == null || !CORE_KEY_REGEX.matches(core)) return null
            return HostPair(
                core = core,
                name = query["name"]?.trim()?.takeIf { it.isNotEmpty() },
                ticketJson = query["ticket"]?.trim()?.takeIf { it.isNotEmpty() },
                address = query["addr"]?.trim()?.takeIf { it.isNotEmpty() },
                serverOrigin = serverOrigin,
            )
        }

        private fun parseDevicePairing(
            segments: List<String>,
            query: Map<String, String>,
            serverOrigin: String?,
        ): HostPair? {
            if (segments.size != 3) return null
            val core = segments[1].trim().lowercase()
            val action = segments[2].lowercase()
            if (action != "pairing" || !CORE_KEY_REGEX.matches(core)) return null
            return HostPair(
                core = core,
                name = query["name"]?.trim()?.takeIf { it.isNotEmpty() },
                ticketJson = query["ticket"]?.trim()?.takeIf { it.isNotEmpty() },
                address = query["addr"]?.trim()?.takeIf { it.isNotEmpty() },
                serverOrigin = serverOrigin,
            )
        }

        private fun parseHostSignIn(
            segments: List<String>,
            query: Map<String, String>,
            serverOrigin: String?,
        ): HostSignIn? {
            if (segments.size != 1) return null
            val rawCode = query["code"]
            val normalized =
                if (rawCode != null) {
                    rawCode.trim().uppercase().takeIf { HOST_CODE_REGEX.matches(it) } ?: return null
                } else {
                    null
                }
            return HostSignIn(
                code = normalized,
                serverOrigin = serverOrigin,
            )
        }

        private fun parseShare(
            segments: List<String>,
            rawFragment: String?,
            serverOrigin: String?,
        ): ShareChat? {
            if (segments.size != 2) return null
            val shareId = segments[1].trim().takeIf { SHARE_ID_REGEX.matches(it) } ?: return null
            val key = rawFragment?.trim()?.takeIf { it.isNotEmpty() && !hasControlChars(it) } ?: return null
            return ShareChat(
                shareId = shareId,
                fragmentKey = key,
                serverOrigin = serverOrigin,
            )
        }

        private fun parseQueryPairs(rawQuery: String?): List<Pair<String, String>>? {
            if (rawQuery.isNullOrBlank()) return emptyList()
            val result = ArrayList<Pair<String, String>>()
            for (pair in rawQuery.split('&')) {
                if (pair.isBlank()) continue
                val eq = pair.indexOf('=')
                val rawKey = if (eq >= 0) pair.substring(0, eq) else pair
                val rawVal = if (eq >= 0) pair.substring(eq + 1) else ""
                val key = decodeQueryComponent(rawKey) ?: return null
                val value = decodeQueryComponent(rawVal) ?: return null
                if (key.isNotEmpty()) result.add(key to value)
            }
            return result
        }

        private fun decodePathSegment(value: String): String? =
            runCatching { URLDecoder.decode(value.replace("+", "%2B"), "UTF-8") }.getOrNull()

        private fun decodeQueryComponent(value: String): String? =
            runCatching { URLDecoder.decode(value, "UTF-8") }.getOrNull()

        private fun hasControlChars(value: String): Boolean = value.any { it.code < 0x20 || it.code == 0x7f }
    }
}
