package com.nodelike.sikemux.stash

import androidx.compose.runtime.Immutable
import com.nodelike.sikemux.core.DeviceAccess
import com.nodelike.sikemux.core.DeviceView
import com.nodelike.sikemux.core.PairedDevice

/** A project's chief the share sheet offers to put what is shared in, as an unsent draft attachment. */
@Immutable
data class ShareChief(
    val host: String,
    val hostName: String,
    val projectId: String,
    val project: String,
    val chatId: String,
    val provider: String,
    val activeAt: Long,
) {
    val target: StashTarget get() = StashTarget(hostKey = host, chatId = chatId)
}

/**
 * One row per project chief across every host this phone has full access to, the project the phone last had open
 * first, then the most recently active.
 */
fun shareChiefs(hosts: List<Pair<PairedDevice, DeviceView?>>): List<ShareChief> {
    val opened =
        hosts
            .mapNotNull { (device, _) -> device.project?.let { device to it } }
            .maxByOrNull { it.first.lastSeen ?: 0 }
            ?.let { (device, project) -> device.core to project }
    return hosts
        .filter { (device, view) -> device.access == DeviceAccess.FULL && view != null }
        .flatMap { (device, view) ->
            view?.chiefTargets.orEmpty().map { target ->
                ShareChief(
                    host = device.core,
                    hostName = device.displayName,
                    projectId = target.projectId,
                    project = target.project,
                    chatId = target.chatId,
                    provider = target.provider,
                    activeAt = target.activeAt,
                )
            }
        }.sortedWith(
            compareByDescending<ShareChief> { opened == (it.host to it.projectId) }.thenByDescending { it.activeAt },
        )
}
