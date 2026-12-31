package com.nodelike.sikemux.app

import android.net.Uri
import androidx.compose.runtime.Immutable
import com.nodelike.sikemux.core.FoundLine
import com.nodelike.sikemux.core.OrgJoinInvite
import com.nodelike.sikemux.core.OrgJoinParseResult
import com.nodelike.sikemux.core.OrgJoinUri
import com.nodelike.sikemux.core.ServerId
import com.nodelike.sikemux.core.ServerInvite
import com.nodelike.sikemux.core.ServerInviteUri
import com.nodelike.sikemux.home.HomeTab
import com.nodelike.sikemux.voice.DictateRequest
import java.net.URI
import java.net.URLDecoder

@Immutable
sealed interface Route {
    data object Home : Route

    data class Chat(
        val core: String,
        val agentId: String,
        val pendingFind: FoundLine? = null,
    ) : Route

    data class Terminal(
        val core: String,
        val session: Long,
        val title: String,
    ) : Route

    data class NewChat(
        val core: String? = null,
        val projectId: String? = null,
        val launcherId: String? = null,
    ) : Route

    data class Call(
        val core: String,
        val callId: String,
    ) : Route

    data class Artifact(
        val core: String,
        val pageId: String,
        val title: String? = null,
    ) : Route

    data class Pairing(
        val core: String,
    ) : Route

    data class HostSignIn(
        val code: String? = null,
        val serverOrigin: String? = null,
    ) : Route

    data class ShareChat(
        val shareId: String,
        val key: String?,
        val serverOrigin: String? = null,
    ) : Route

    data object DeleteAccount : Route

    data class SignIn(
        val email: String? = null,
    ) : Route

    data object Servers : Route
}

@Immutable
internal sealed interface DeepLinkTarget {
    data class OpenRoute(
        val route: Route,
        val selectCore: String? = null,
        val selectTab: HomeTab? = null,
    ) : DeepLinkTarget

    data object OpenStash : DeepLinkTarget

    data class OpenServerInvite(
        val invite: ServerInvite,
    ) : DeepLinkTarget

    data class OpenDictate(
        val request: DictateRequest,
    ) : DeepLinkTarget

    data class JoinOrg(
        val result: OrgJoinParseResult,
    ) : DeepLinkTarget
}

internal object DeepLinkParser {
    private val ACCEPTED_SCHEMES = setOf("sikemux", "sikemux-dev")
    private val HOST_CODE_REGEX = Regex("""^[A-Z0-9]{4}-?[A-Z0-9]{4}$""")
    private val SHARE_ID_REGEX = Regex("""^[A-Za-z0-9_-]{1,128}$""")
    private val CLOUD_WEB_ORIGINS =
        setOf(
            "https://app.sikemux.com",
            "https://sikemux.com",
            "https://www.sikemux.com",
            "https://api.sikemux.com",
        )

    private data class ResolvedOrigin(
        val origin: String?,
    )

    private data class ParsedCode(
        val code: String?,
    )

    fun parse(uri: Uri): DeepLinkTarget? = parse(uri.toString())

    fun parse(raw: String): DeepLinkTarget? {
        val trimmed = raw.trim()
        if (trimmed.isEmpty() || hasControlChars(trimmed)) return null
        val uri = runCatching { URI(trimmed) }.getOrNull() ?: return null
        val scheme = uri.scheme?.lowercase() ?: return null
        if (uri.rawUserInfo != null || uri.rawAuthority?.contains('@') == true) return null
        return when {
            scheme == "https" -> parseHttps(uri)
            scheme in ACCEPTED_SCHEMES -> parseAppScheme(trimmed, uri)
            else -> null
        }
    }

    private fun parseHttps(uri: URI): DeepLinkTarget? {
        val httpsOrigin = extractHttpsOrigin(uri) ?: return null
        val segments = safePathSegments(uri.rawPath) ?: return null
        val params = parseQueryPairs(uri.rawQuery) ?: return null
        val nonCloudOrigin = httpsOrigin.takeUnless { it in CLOUD_WEB_ORIGINS }
        return when (segments.firstOrNull()?.lowercase()) {
            "s", "share" -> parseHttpsShare(segments, params, uri.fragment, httpsOrigin)
            "join" -> parseHttpsJoin(segments, params, uri.fragment, nonCloudOrigin)
            "host-sign-in" -> parseHttpsHostSignIn(segments, params, httpsOrigin)
            "server" -> parseHttpsServer(segments, params, nonCloudOrigin)
            else -> null
        }
    }

    private fun parseHttpsShare(
        segments: List<String>,
        params: List<Pair<String, String>>,
        fragment: String?,
        implicitOrigin: String?,
    ): DeepLinkTarget? {
        if (segments.size != 2) return null
        val shareId = segments[1].takeIf { SHARE_ID_REGEX.matches(it) } ?: return null
        val serverOrigin = resolveServerOrigin(params, implicitOrigin) ?: return null
        if (fragment != null && hasControlChars(fragment)) return null
        val key = fragment?.takeIf { it.isNotBlank() }
        return DeepLinkTarget.OpenRoute(
            Route.ShareChat(shareId = shareId, key = key, serverOrigin = serverOrigin.origin),
        )
    }

    private fun parseHttpsJoin(
        segments: List<String>,
        params: List<Pair<String, String>>,
        fragment: String?,
        implicitOrigin: String?,
    ): DeepLinkTarget? {
        if (segments.size != 1) return null
        val serverOrigin =
            resolveServerOrigin(params, implicitOrigin)
                ?: return DeepLinkTarget.JoinOrg(OrgJoinParseResult.InvalidServer)
        val fromFragment = fragment?.takeIf { it.isNotEmpty() }
        val fromQuery = firstParam(params, "token")?.takeIf { it.isNotEmpty() }
        val token =
            (fromFragment ?: fromQuery)?.takeIf(OrgJoinUri::isValidInviteToken)
                ?: return DeepLinkTarget.JoinOrg(OrgJoinParseResult.InvalidToken)
        val origin = serverOrigin.origin
        val serverId =
            if (origin != null && origin !in CLOUD_WEB_ORIGINS) {
                ServerId.fromOrigin(origin) ?: return DeepLinkTarget.JoinOrg(OrgJoinParseResult.InvalidServer)
            } else {
                ServerId.CLOUD
            }
        val normalizedOrigin = if (serverId.isCloud) null else origin
        return DeepLinkTarget.JoinOrg(
            OrgJoinParseResult.Valid(
                OrgJoinInvite(token = token, serverOrigin = normalizedOrigin, serverId = serverId),
            ),
        )
    }

    private fun parseHttpsHostSignIn(
        segments: List<String>,
        params: List<Pair<String, String>>,
        implicitOrigin: String?,
    ): DeepLinkTarget? {
        if (segments.size != 1) return null
        val serverOrigin = resolveServerOrigin(params, implicitOrigin) ?: return null
        val parsedCode = parseHostSignInCode(firstParam(params, "code")) ?: return null
        return DeepLinkTarget.OpenRoute(
            Route.HostSignIn(code = parsedCode.code, serverOrigin = serverOrigin.origin),
        )
    }

    private fun parseHttpsServer(
        segments: List<String>,
        params: List<Pair<String, String>>,
        implicitOrigin: String?,
    ): DeepLinkTarget? {
        if (segments.size != 1) return null
        val explicitUrl = firstParam(params, "url")
        val targetOrigin =
            if (explicitUrl != null) {
                ServerId.canonicalOrigin(explicitUrl) ?: return null
            } else {
                val resolved = resolveServerOrigin(params, implicitOrigin) ?: return null
                resolved.origin ?: return null
            }
        val serverId = ServerId.fromOrigin(targetOrigin) ?: return null
        val name = firstParam(params, "name")?.trim()?.takeIf { it.isNotEmpty() && !hasControlChars(it) }
        return DeepLinkTarget.OpenServerInvite(
            ServerInvite(origin = targetOrigin, serverId = serverId, suggestedName = name),
        )
    }

    private fun parseAppScheme(
        raw: String,
        uri: URI,
    ): DeepLinkTarget? {
        val host = uri.host?.lowercase().orEmpty()
        val segments = safePathSegments(uri.rawPath) ?: return null
        val params = parseQueryPairs(uri.rawQuery) ?: return null
        return when (host) {
            "stash" -> DeepLinkTarget.OpenStash
            "dictate" ->
                DeepLinkTarget.OpenDictate(
                    DictateRequest(
                        core = firstParam(params, "core")?.takeIf(String::isNotBlank),
                        project = firstParam(params, "project")?.takeIf(String::isNotBlank),
                        source = firstParam(params, "source")?.takeIf(String::isNotBlank),
                    ),
                )
            "new-chat" ->
                DeepLinkTarget.OpenRoute(
                    Route.NewChat(
                        core = firstParam(params, "core"),
                        projectId = firstParam(params, "project"),
                    ),
                )
            "server" -> ServerInviteUri.parse(raw)?.let(DeepLinkTarget::OpenServerInvite)
            "join" -> OrgJoinUri.parse(raw)?.let(DeepLinkTarget::JoinOrg)
            "host-sign-in" -> parseCustomHostSignIn(segments, params)
            "delete-account" -> DeepLinkTarget.OpenRoute(Route.DeleteAccount)
            "sign-in", "signin" -> DeepLinkTarget.OpenRoute(Route.SignIn(firstParam(params, "email")))
            "servers" -> DeepLinkTarget.OpenRoute(Route.Servers)
            "share" -> parseCustomShare(segments, params, uri.fragment)
            "device" -> parseDeviceLink(segments, params)
            else -> null
        }
    }

    private fun parseCustomHostSignIn(
        segments: List<String>,
        params: List<Pair<String, String>>,
    ): DeepLinkTarget? {
        if (segments.isNotEmpty()) return null
        val serverOrigin = resolveServerOrigin(params, implicitOrigin = null) ?: return null
        val parsedCode = parseHostSignInCode(firstParam(params, "code")) ?: return null
        return DeepLinkTarget.OpenRoute(
            Route.HostSignIn(
                code = parsedCode.code,
                serverOrigin = serverOrigin.origin,
            ),
        )
    }

    private fun parseHostSignInCode(rawCode: String?): ParsedCode? {
        if (rawCode == null) return ParsedCode(null)
        if (hasControlChars(rawCode)) return null
        val normalized = rawCode.trim().uppercase().takeIf { HOST_CODE_REGEX.matches(it) } ?: return null
        return ParsedCode(normalized)
    }

    private fun parseCustomShare(
        segments: List<String>,
        params: List<Pair<String, String>>,
        fragment: String?,
    ): DeepLinkTarget? {
        val id = segments.singleOrNull()?.takeIf { SHARE_ID_REGEX.matches(it) } ?: return null
        if (fragment != null && hasControlChars(fragment)) return null
        val queryKey = firstParam(params, "key")
        if (queryKey != null && hasControlChars(queryKey)) return null
        val key = fragment?.takeIf { it.isNotBlank() } ?: queryKey
        val serverOrigin = resolveServerOrigin(params, implicitOrigin = null) ?: return null
        return DeepLinkTarget.OpenRoute(Route.ShareChat(shareId = id, key = key, serverOrigin = serverOrigin.origin))
    }

    private fun parseDeviceLink(
        segments: List<String>,
        params: List<Pair<String, String>>,
    ): DeepLinkTarget? {
        val core = segments.getOrNull(0)?.takeIf { it.isNotBlank() } ?: return null
        val section = segments.getOrNull(1)?.lowercase()
        val targetId = segments.getOrNull(2)?.takeIf { it.isNotBlank() }
        val route =
            when (section) {
                null -> Route.Home
                "chat" -> targetId?.let { Route.Chat(core = core, agentId = it) } ?: Route.Home
                "call", "ask" -> targetId?.let { Route.Call(core = core, callId = it) } ?: Route.Home
                "page", "artifact" -> targetId?.let { Route.Artifact(core = core, pageId = it) } ?: Route.Home
                "new", "new-chat" ->
                    Route.NewChat(
                        core = core,
                        projectId = firstParam(params, "project"),
                        launcherId = firstParam(params, "launcher"),
                    )
                "pairing" -> Route.Pairing(core = core)
                else -> Route.Home
            }
        val tab = firstParam(params, "tab")?.let(HomeTab::fromKey)
        return DeepLinkTarget.OpenRoute(route = route, selectCore = core, selectTab = tab)
    }

    private fun extractHttpsOrigin(uri: URI): String? {
        if (uri.port == 0) return null
        val rawHost = uri.host?.lowercase()?.takeIf { it.isNotBlank() } ?: return null
        val host = if (rawHost.contains(':') && !rawHost.startsWith("[")) "[$rawHost]" else rawHost
        val candidate = if (uri.port > 0) "https://$host:${uri.port}" else "https://$host"
        return ServerId.canonicalOrigin(candidate)
    }

    private fun safePathSegments(rawPath: String?): List<String>? {
        if (rawPath.isNullOrEmpty() || rawPath == "/") return emptyList()
        val trimmed = rawPath.removePrefix("/").removeSuffix("/")
        val segments = ArrayList<String>()
        for (part in trimmed.split('/')) {
            if (part.isEmpty() || part == "." || part == "..") return null
            val decoded = decodePathSegment(part) ?: return null
            if (isUnsafeSegment(decoded)) return null
            segments.add(decoded)
        }
        return segments
    }

    private fun isUnsafeSegment(decoded: String): Boolean {
        if (decoded.isBlank() || hasControlChars(decoded)) return true
        if (decoded == "." || decoded == "..") return true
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

    private fun parseQueryPairs(rawQuery: String?): List<Pair<String, String>>? {
        if (rawQuery.isNullOrBlank()) return emptyList()
        val pairs = ArrayList<Pair<String, String>>()
        for (segment in rawQuery.split('&')) {
            if (segment.isBlank()) continue
            val eq = segment.indexOf('=')
            val rawKey = if (eq >= 0) segment.substring(0, eq) else segment
            val rawVal = if (eq >= 0) segment.substring(eq + 1) else ""
            val key = decodeQueryComponent(rawKey) ?: return null
            val value = decodeQueryComponent(rawVal) ?: return null
            pairs.add(key to value)
        }
        return pairs
    }

    private fun firstParam(
        params: List<Pair<String, String>>,
        name: String,
    ): String? = params.firstOrNull { it.first == name }?.second

    private fun decodePathSegment(value: String): String? =
        runCatching { URLDecoder.decode(value.replace("+", "%2B"), "UTF-8") }.getOrNull()

    private fun decodeQueryComponent(value: String): String? =
        runCatching { URLDecoder.decode(value, "UTF-8") }.getOrNull()

    private fun hasControlChars(value: String): Boolean = value.any { it.code < 0x20 || it.code == 0x7f }
}
