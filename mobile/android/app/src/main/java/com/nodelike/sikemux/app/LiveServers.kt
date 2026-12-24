package com.nodelike.sikemux.app

import android.app.Activity
import com.nodelike.sikemux.auth.AccountState
import com.nodelike.sikemux.auth.Registration
import com.nodelike.sikemux.auth.ServerReach
import com.nodelike.sikemux.auth.ServerRegistry
import com.nodelike.sikemux.auth.Servers
import com.nodelike.sikemux.auth.reach
import com.nodelike.sikemux.core.DiscoveredServer
import com.nodelike.sikemux.core.ServerId
import com.nodelike.sikemux.settings.AccountActions
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.map

/** The servers this phone is really signed in to. */
internal class LiveServers(
    private val registry: ServerRegistry,
    private val attachments: ServerAttachments,
) : Servers {
    override val all = registry.servers

    override suspend fun find(urlOrEmail: String): DiscoveredServer = registry.discoverServer(urlOrEmail)

    override suspend fun signIn(
        found: DiscoveredServer,
        activity: Activity,
    ) {
        val known = registry.plane(found.serverId) != null
        val before = registry.activeServerId.value
        var signedIn = false
        registry.addServer(found.origin, found.config)
        if (before in registry.signedInAccountsByServer) registry.setActiveServer(before)
        try {
            registry.signInOidc(found.serverId, activity)
            signedIn = true
        } finally {
            if (!signedIn && !known) registry.removeServer(found.serverId)
            if (!signedIn) registry.setActiveServer(before)
        }
    }

    override suspend fun signInAgain(
        id: ServerId,
        activity: Activity,
    ) = registry.signInOidc(id, activity)

    override suspend fun retry(id: ServerId): ServerReach {
        val plane = registry.plane(id) ?: return ServerReach.SignedOut
        val account = plane.accountStore
        val registered = (account.state.value as? AccountState.SignedIn)?.registration == Registration.Registered
        if (registered) account.hosts.retry() else account.retryRegistration()
        return account.state.map { plane.toSummary(it).reach }.first { it != ServerReach.Connecting }
    }

    override suspend fun signOut(id: ServerId): String? = actions(id)?.signOut()

    override suspend fun signOutAnyway(id: ServerId) {
        actions(id)?.signOutAnyway()
    }

    override suspend fun remove(id: ServerId) {
        registry.removeServer(id)
    }

    override suspend fun deviceKey(id: ServerId): String =
        (registry.plane(id) ?: registry.cloudPlane).identityStore.deviceIdentity().id()

    private fun actions(id: ServerId): AccountActions? =
        registry.plane(id)?.let {
            val name = if (id.isCloud) "Sikemux" else it.displayName
            AccountActions(it.accountStore, it.identityStore, attachments.requirePushTokens(id), name)
        }
}
