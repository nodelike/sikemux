package com.nodelike.sikemux.stash

import com.nodelike.sikemux.core.Hub

/** What the share screen needs from the app, which builds it once and holds it for the whole process. */
interface StashGraph {
    val hub: Hub
    val stashApi: StashApi
    val stashStore: StashStore

    fun stashApiForHost(hostKey: String?): StashApi = stashApi
}
