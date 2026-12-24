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
        private val ALLOWED_SCHEMES = setOf("sikemux", "sikemux-dev", "https")
        private val ALLOWED_WEB_HOSTS = setOf("sikemux.com", "www.sikemux.com", "app.sikemux.com")

        fun parse(raw: String): PairingLink? {
            val uri = raw.trim().takeIf { it.isNotEmpty() }?.let { runCatching { URI(it) }.getOrNull() } ?: return null
            val scheme = uri.scheme?.lowercase() ?: return null
            if (scheme !in ALLOWED_SCHEMES || (scheme == "https" && uri.host?.lowercase() !in ALLOWED_WEB_HOSTS)) {
                return null
            }

            val segments = extractSegments(scheme, uri)
            val query = parseQuery(uri.rawQuery)
            return when (segments.firstOrNull()?.lowercase()) {
                "server" -> ServerInviteUri.parse(raw)?.let(PairingLink::Server)
                "pair", "join" -> parsePair(segments, query)
                "device" -> parseDevicePairing(segments, query)
                "host-sign-in" -> parseHostSignIn(query)
                "share" -> parseShare(segments, query, uri.rawFragment)
                else -> null
            }
        }

        private fun extractSegments(
            scheme: String,
            uri: URI,
        ): List<String> {
            val rawParts = mutableListOf<String>()
            if (scheme != "https") {
                uri.host?.takeIf { it.isNotBlank() }?.let(rawParts::add)
            }
            uri.rawPath
                ?.split('/')
                ?.filter { it.isNotBlank() }
                ?.map(::decodeComponent)
                ?.let(rawParts::addAll)
            return rawParts
        }

        private fun parsePair(
            segments: List<String>,
            query: Map<String, String>,
        ): HostPair? {
            val core = (segments.getOrNull(1) ?: query["core"] ?: query["host"])?.trim()?.lowercase()
            if (core == null || !CORE_KEY_REGEX.matches(core)) return null
            return HostPair(
                core = core,
                name = query["name"]?.trim()?.takeIf { it.isNotEmpty() },
                ticketJson = query["ticket"]?.trim()?.takeIf { it.isNotEmpty() },
                address = query["addr"]?.trim()?.takeIf { it.isNotEmpty() },
                serverOrigin = query["server"]?.let(ServerId::canonicalOrigin),
            )
        }

        private fun parseDevicePairing(
            segments: List<String>,
            query: Map<String, String>,
        ): HostPair? {
            val core = segments.getOrNull(1)?.trim()?.lowercase() ?: return null
            val action = segments.getOrNull(2)?.lowercase()
            if (action != "pairing" || !CORE_KEY_REGEX.matches(core)) return null
            return HostPair(
                core = core,
                name = query["name"]?.trim()?.takeIf { it.isNotEmpty() },
                ticketJson = query["ticket"]?.trim()?.takeIf { it.isNotEmpty() },
                address = query["addr"]?.trim()?.takeIf { it.isNotEmpty() },
                serverOrigin = query["server"]?.let(ServerId::canonicalOrigin),
            )
        }

        private fun parseHostSignIn(query: Map<String, String>): HostSignIn {
            val normalized = query["code"]?.trim()?.uppercase()?.takeIf { HOST_CODE_REGEX.matches(it) }
            return HostSignIn(
                code = normalized,
                serverOrigin = query["server"]?.let(ServerId::canonicalOrigin),
            )
        }

        private fun parseShare(
            segments: List<String>,
            query: Map<String, String>,
            rawFragment: String?,
        ): ShareChat? {
            val shareId = segments.getOrNull(1)?.trim()?.takeIf { it.isNotEmpty() } ?: return null
            val key = rawFragment?.trim()?.takeIf { it.isNotEmpty() } ?: return null
            return ShareChat(
                shareId = shareId,
                fragmentKey = key,
                serverOrigin = query["server"]?.let(ServerId::canonicalOrigin),
            )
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
}
