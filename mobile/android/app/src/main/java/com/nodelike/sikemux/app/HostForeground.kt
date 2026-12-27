package com.nodelike.sikemux.app

import com.nodelike.sikemux.auth.ServerRegistry
import com.nodelike.sikemux.core.Hub

/** Keeps hosts and accounts connected while any screen needs them, so one closing never drops another's. */
internal class HostForeground(
    private val hub: Hub,
    private val servers: ServerRegistry,
    private val showcase: () -> Boolean,
) {
    private val holders = mutableSetOf<Any>()

    fun hold(
        holder: Any,
        held: Boolean,
    ) {
        when {
            held -> {
                holders += holder
                if (!showcase()) servers.foregroundAll()
                hub.onAppForeground()
            }
            holders.remove(holder) && holders.isEmpty() -> {
                if (!showcase()) servers.backgroundAll()
                hub.onAppBackground()
            }
        }
    }
}
