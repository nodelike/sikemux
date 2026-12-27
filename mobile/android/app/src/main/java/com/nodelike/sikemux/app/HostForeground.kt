package com.nodelike.sikemux.app

import com.nodelike.sikemux.core.Hub

/** Keeps the hosts connected while any screen needs them, so one closing never drops another's. */
internal class HostForeground(
    private val hub: Hub,
) {
    private val holders = mutableSetOf<Any>()

    fun hold(
        holder: Any,
        held: Boolean,
    ) {
        when {
            held -> {
                holders += holder
                hub.onAppForeground()
            }
            holders.remove(holder) && holders.isEmpty() -> hub.onAppBackground()
        }
    }
}
