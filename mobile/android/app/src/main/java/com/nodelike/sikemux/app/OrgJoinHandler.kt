package com.nodelike.sikemux.app

import com.nodelike.sikemux.auth.AccountState
import com.nodelike.sikemux.auth.ServerPlane
import com.nodelike.sikemux.auth.ServerRegistry
import com.nodelike.sikemux.core.ActiveHostSelection
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.JoinOrgParams
import com.nodelike.sikemux.core.OrgJoinInvite
import com.nodelike.sikemux.core.OrgJoinParseResult
import com.nodelike.sikemux.core.PairedDevice
import com.nodelike.sikemux.core.PhoneCall
import com.nodelike.sikemux.core.ServerId
import com.nodelike.sikemux.core.ServerInvite
import com.nodelike.sikemux.core.call
import com.nodelike.sikemux.core.problemOf
import com.nodelike.sikemux.design.ToastState
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import uniffi.sikemux_mobile.ConnectionInterface
import java.net.URI

private const val CONNECT_WAIT_MS = 8_000L
private const val CONNECT_POLL_MS = 100L

internal fun AppContainer.createAppRouter(): Router {
    val orgJoinHandler = OrgJoinHandler(hub, serverRegistry, toast, appScope)
    return Router(
        selectHost = hub::selectHost,
        onServerInvite = serverRegistry::onInviteUri,
        onOrgJoin = orgJoinHandler::handle,
    )
}

internal class OrgJoinHandler(
    private val hub: Hub,
    private val serverRegistry: ServerRegistry,
    private val toast: ToastState,
    private val scope: CoroutineScope,
) {
    fun handle(result: OrgJoinParseResult) {
        when (result) {
            OrgJoinParseResult.InvalidServer ->
                toast.show("That organization invite points to an invalid server URL.", done = false)
            OrgJoinParseResult.InvalidToken ->
                toast.show("That organization invite link is missing a valid token.", done = false)
            is OrgJoinParseResult.Valid -> {
                scope.launch { joinOrg(result.invite) }
            }
        }
    }

    private suspend fun joinOrg(invite: OrgJoinInvite) {
        val matchedPlane = findMatchingPlane(invite)
        val targetServerId = matchedPlane?.serverId ?: invite.serverId
        val host = pickHostForServer(targetServerId)
        if (host == null) {
            handleMissingHost(invite, targetServerId, matchedPlane)
            return
        }

        val watch = hub.watch(host.core)
        try {
            val connection = waitForConnection(host.core)
            if (connection == null) {
                toast.show("Couldn't reach ${host.displayName} to join this organization.", done = false)
                return
            }
            val joined =
                runCatching {
                    connection.call(
                        PhoneCall.AccountJoinOrg,
                        JoinOrgParams(
                            token = invite.token,
                            server = invite.rpcServerOrigin(targetServerId),
                        ),
                    )
                }
            joined.fold(
                onSuccess = { org -> toast.show("Joined ${org.name}") },
                onFailure = { error -> toast.show(problemOf(error), done = false) },
            )
        } finally {
            watch.close()
        }
    }

    private fun findMatchingPlane(invite: OrgJoinInvite): ServerPlane? {
        serverRegistry.plane(invite.serverId)?.let { return it }
        val origin = invite.serverOrigin ?: return null
        return serverRegistry.planes.firstOrNull { plane ->
            plane.authConfig.appOrigin?.let(ServerId::canonicalOrigin) == origin
        }
    }

    private fun pickHostForServer(serverId: ServerId): PairedDevice? {
        val candidates = hub.paired.value.devices.filter { it.owningServerId == serverId }
        if (candidates.isEmpty()) return null
        val selectedCore = (hub.selection.value as? ActiveHostSelection.Single)?.core
        return candidates.firstOrNull { it.core == selectedCore }
            ?: candidates.firstOrNull { hub.live(it.core).connection != null }
            ?: candidates.first()
    }

    private fun handleMissingHost(
        invite: OrgJoinInvite,
        targetServerId: ServerId,
        matchedPlane: ServerPlane?,
    ) {
        val origin = invite.serverOrigin
        if (targetServerId.isCloud || origin == null) {
            toast.show("Connect a Sikemux host to join this organization.", done = false)
            return
        }
        val signedIn = matchedPlane?.accountStore?.state?.value is AccountState.SignedIn
        if (!signedIn) {
            serverRegistry.onInviteUri(ServerInvite(origin = origin, serverId = targetServerId))
            toast.show(
                "Sign in to ${hostLabel(origin)} and connect a host to join this organization.",
                done = false,
            )
        } else {
            val name = matchedPlane?.displayName ?: hostLabel(origin)
            toast.show("Connect a host on $name to join this organization.", done = false)
        }
    }

    private suspend fun waitForConnection(core: String): ConnectionInterface? {
        val live = hub.live(core)
        val deadline = System.currentTimeMillis() + CONNECT_WAIT_MS
        while (System.currentTimeMillis() < deadline) {
            live.connection?.let { return it }
            if (live.settled) return null
            delay(CONNECT_POLL_MS)
        }
        return live.connection
    }

    private fun hostLabel(origin: String): String {
        val uri = runCatching { URI(origin) }.getOrNull()
        val host = uri?.host?.takeIf { it.isNotBlank() } ?: return origin
        return if (uri.port > 0) "$host:${uri.port}" else host
    }
}
