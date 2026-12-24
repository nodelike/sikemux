package com.nodelike.sikemux.app

import com.nodelike.sikemux.auth.ServerRegistry
import com.nodelike.sikemux.auth.keptProfile
import com.nodelike.sikemux.core.ServerId
import com.nodelike.sikemux.stash.StashServer
import com.nodelike.sikemux.stash.StashStore
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.filter
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch

/** The stash on whichever server is the active one when it is asked. */
internal class ActiveStash(
    private val current: () -> StashServer,
) : StashServer {
    override suspend fun list(cursor: String?) = current().list(cursor)

    override suspend fun take(id: String) = current().take(id)

    override suspend fun remove(id: String) = current().remove(id)

    override suspend fun see(at: String) = current().see(at)
}

/** Reads the stash again when its server says it changed, and starts over once another account is the active one. */
internal fun CoroutineScope.followActiveStash(
    registry: ServerRegistry,
    store: StashStore,
    showing: () -> Boolean,
) {
    store.follow(registry.stashChanges.filter { it == registry.activePlane.serverId }.map { })
    launch {
        var shown: Pair<ServerId, String?>? = null
        combine(registry.servers, registry.activeServerId) { _, _ -> registry.activePlane }
            .map { it.serverId to it.accountStore.state.value.keptProfile?.userId }
            .distinctUntilChanged()
            .collect { account ->
                if (account.second == null || !showing()) return@collect
                if (shown != null && shown != account) store.forget()
                shown = account
                store.changed()
            }
    }
}
