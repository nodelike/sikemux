package com.nodelike.sikemux.app

import android.net.Uri
import androidx.compose.runtime.Immutable
import com.nodelike.sikemux.core.FoundLine
import com.nodelike.sikemux.core.OrgJoinParseResult
import com.nodelike.sikemux.core.OrgJoinUri
import com.nodelike.sikemux.core.ServerInvite
import com.nodelike.sikemux.core.ServerInviteUri
import com.nodelike.sikemux.home.HomeTab
import com.nodelike.sikemux.voice.DictateRequest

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

    fun parse(uri: Uri): DeepLinkTarget? {
        val scheme = uri.scheme?.lowercase() ?: return null
        if (scheme == "https" && uri.host.equals("app.sikemux.com", ignoreCase = true)) {
            return parseShareUrl(uri)
        }
        if (scheme !in ACCEPTED_SCHEMES) return null
        return parseAppScheme(uri)
    }

    private fun parseShareUrl(uri: Uri): DeepLinkTarget? {
        val segments = uri.pathSegments.orEmpty()
        if (segments.size < 2 || segments[0] != "s") return null
        val shareId = segments[1].takeIf { it.isNotBlank() } ?: return null
        val key = uri.fragment?.takeIf { it.isNotBlank() }
        return DeepLinkTarget.OpenRoute(Route.ShareChat(shareId = shareId, key = key))
    }

    private fun parseAppScheme(uri: Uri): DeepLinkTarget? {
        val host = uri.host?.lowercase().orEmpty()
        val segments = uri.pathSegments.orEmpty()
        return when (host) {
            "stash" -> DeepLinkTarget.OpenStash
            "dictate" ->
                DeepLinkTarget.OpenDictate(
                    DictateRequest(
                        core = uri.getQueryParameter("core")?.takeIf(String::isNotBlank),
                        project = uri.getQueryParameter("project")?.takeIf(String::isNotBlank),
                        source = uri.getQueryParameter("source")?.takeIf(String::isNotBlank),
                    ),
                )
            "new-chat" ->
                DeepLinkTarget.OpenRoute(
                    Route.NewChat(
                        core = uri.getQueryParameter("core"),
                        projectId = uri.getQueryParameter("project"),
                    ),
                )
            "server" -> ServerInviteUri.parse(uri.toString())?.let(DeepLinkTarget::OpenServerInvite)
            "join" -> OrgJoinUri.parse(uri.toString())?.let(DeepLinkTarget::JoinOrg)
            "host-sign-in" ->
                DeepLinkTarget.OpenRoute(
                    Route.HostSignIn(
                        code = uri.getQueryParameter("code"),
                        serverOrigin = ServerInviteUri.extractServerOrigin(uri.encodedQuery),
                    ),
                )
            "delete-account" -> DeepLinkTarget.OpenRoute(Route.DeleteAccount)
            "sign-in", "signin" -> DeepLinkTarget.OpenRoute(Route.SignIn(uri.getQueryParameter("email")))
            "servers" -> DeepLinkTarget.OpenRoute(Route.Servers)
            "share" -> {
                val id = segments.firstOrNull()?.takeIf { it.isNotBlank() } ?: return null
                val key = uri.fragment?.takeIf { it.isNotBlank() } ?: uri.getQueryParameter("key")
                val origin = ServerInviteUri.extractServerOrigin(uri.encodedQuery)
                DeepLinkTarget.OpenRoute(Route.ShareChat(shareId = id, key = key, serverOrigin = origin))
            }
            "device" -> parseDeviceLink(segments, uri)
            else -> null
        }
    }

    private fun parseDeviceLink(
        segments: List<String>,
        uri: Uri,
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
                        projectId = uri.getQueryParameter("project"),
                        launcherId = uri.getQueryParameter("launcher"),
                    )
                "pairing" -> Route.Pairing(core = core)
                else -> Route.Home
            }
        val tab = uri.getQueryParameter("tab")?.let(HomeTab::fromKey)
        return DeepLinkTarget.OpenRoute(route = route, selectCore = core, selectTab = tab)
    }
}
