package com.nodelike.sikemux.asks

import androidx.compose.runtime.Immutable
import com.nodelike.sikemux.core.ActiveHostSelection
import com.nodelike.sikemux.core.CallState
import com.nodelike.sikemux.core.HostSnapshot
import com.nodelike.sikemux.core.PairedDevice
import com.nodelike.sikemux.core.PersonCall

@Immutable
data class PendingAsk(
    val core: String,
    val call: PersonCall,
    val projectName: String?,
    val hostName: String?,
) {
    val key: String get() = "$core/${call.id}"
}

@Immutable
data class PendingAsks(
    val asks: List<PendingAsk> = emptyList(),
    val showsHost: Boolean = false,
    val loaded: Boolean = false,
) {
    fun find(
        core: String,
        callId: String,
    ): PendingAsk? = asks.firstOrNull { it.core == core && it.call.id == callId }

    fun after(ask: PendingAsk): PendingAsk? {
        if (asks.size < 2) return null
        val index = asks.indexOfFirst { it.key == ask.key }
        return asks[(index + 1).mod(asks.size)].takeIf { it.key != ask.key }
    }
}

fun hostsInScope(
    devices: List<PairedDevice>,
    selection: ActiveHostSelection,
): List<PairedDevice> =
    when (selection) {
        ActiveHostSelection.All -> devices
        is ActiveHostSelection.Single -> devices.filter { it.core == selection.core }
    }

fun pendingAsks(
    snapshots: Map<String, HostSnapshot>,
    devices: List<PairedDevice>,
    selection: ActiveHostSelection,
    projectPath: String? = null,
): PendingAsks {
    val hosts = hostsInScope(devices, selection)
    val showsHost = hosts.size > 1
    val asks =
        hosts.flatMap { device ->
            val view = snapshots[device.core]?.view ?: return@flatMap emptyList()
            val projectNames = view.workspace.projects.associate { it.path to it.name }
            view.calls.orEmpty()
                .filter { it.state == CallState.OPEN && (projectPath == null || it.project == projectPath) }
                .map { call ->
                    PendingAsk(
                        core = device.core,
                        call = call,
                        projectName = projectNames[call.project],
                        hostName = if (showsHost) device.name ?: device.core.take(HOST_ID_LENGTH) else null,
                    )
                }
        }
    val loaded = hosts.isEmpty() || hosts.any { snapshots[it.core]?.view != null }
    return PendingAsks(
        asks = asks.sortedWith(compareByDescending<PendingAsk> { it.call.raisedAt }.thenBy { it.key }),
        showsHost = showsHost,
        loaded = loaded,
    )
}

private const val HOST_ID_LENGTH = 8
