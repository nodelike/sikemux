package com.nodelike.sikemux.asks

import androidx.compose.runtime.Immutable
import com.nodelike.sikemux.core.ActiveHostSelection
import com.nodelike.sikemux.core.AgentFace
import com.nodelike.sikemux.core.CallState
import com.nodelike.sikemux.core.CallUpdateState
import com.nodelike.sikemux.core.DeviceView
import com.nodelike.sikemux.core.HostPhase
import com.nodelike.sikemux.core.HostSnapshot
import com.nodelike.sikemux.core.PairedDevice
import com.nodelike.sikemux.core.PersonCall
import com.nodelike.sikemux.design.BuddyArt

val PersonCall.waiting: Boolean get() = isWaiting()

val PersonCall.snoozed: Boolean get() = isSnoozed()

val PersonCall.isUpdating: Boolean
    get() = state == CallState.OPEN && updating?.state == CallUpdateState.UPDATING

/** Stays on screen here, which an ask being updated does even while it waits on nobody. */
fun PersonCall.isShown(nowMs: Long = System.currentTimeMillis()): Boolean =
    state == CallState.OPEN &&
        forwarded == null &&
        (snoozedUntil == null || snoozedUntil <= nowMs)

fun PersonCall.isWaiting(nowMs: Long = System.currentTimeMillis()): Boolean = isShown(nowMs) && !isUpdating

fun PersonCall.isSnoozed(nowMs: Long = System.currentTimeMillis()): Boolean =
    state == CallState.OPEN &&
        forwarded == null &&
        snoozedUntil != null &&
        snoozedUntil > nowMs

fun PersonCall.shownInChat(agentId: String): Boolean {
    val desks = shownIn
    return if (!desks.isNullOrEmpty()) agentId in desks else asker.agentId == agentId
}

fun chatOpenCalls(
    view: DeviceView?,
    agentId: String,
    nowMs: Long = System.currentTimeMillis(),
): List<PersonCall> =
    view?.calls.orEmpty()
        .filter { call -> call.isShown(nowMs) && call.shownInChat(agentId) }
        .sortedByDescending { it.raisedAt }

fun nextChatSnoozeExpiryMs(
    view: DeviceView?,
    agentId: String,
    nowMs: Long = System.currentTimeMillis(),
): Long? =
    view?.calls.orEmpty()
        .asSequence()
        .filter { call -> call.isSnoozed(nowMs) && call.shownInChat(agentId) }
        .mapNotNull { it.snoozedUntil }
        .minOrNull()

@Immutable
data class PendingAsk(
    val core: String,
    val call: PersonCall,
    val projectName: String?,
    val hostName: String?,
    val askerFace: AgentFace? = null,
    val faceMotion: Boolean = false,
) {
    val key: String get() = "$core/${call.id}"
}

@Immutable
data class PendingAsks(
    val asks: List<PendingAsk> = emptyList(),
    val snoozed: List<PendingAsk> = emptyList(),
    val showsHost: Boolean = false,
    val loaded: Boolean = false,
) {
    fun find(
        core: String,
        callId: String,
    ): PendingAsk? = asks.firstOrNull { it.core == core && it.call.id == callId }

    fun findSnoozed(
        core: String,
        callId: String,
    ): PendingAsk? = snoozed.firstOrNull { it.core == core && it.call.id == callId }

    fun after(ask: PendingAsk): PendingAsk? {
        if (asks.size < 2) return null
        val index = asks.indexOfFirst { it.key == ask.key }
        return asks[(index + 1).mod(asks.size)].takeIf { it.key != ask.key }
    }

    fun nextSnoozeExpiryMs(nowMs: Long = System.currentTimeMillis()): Long? =
        snoozed.mapNotNull { it.call.snoozedUntil }.filter { it > nowMs }.minOrNull()
}

fun hostsInScope(
    devices: List<PairedDevice>,
    selection: ActiveHostSelection,
): List<PairedDevice> =
    when (selection) {
        ActiveHostSelection.All -> devices
        is ActiveHostSelection.Single -> devices.filter { it.core == selection.core }
    }

private fun hostsForAsks(
    hosts: List<PairedDevice>,
    snapshots: Map<String, HostSnapshot>,
    selection: ActiveHostSelection,
): List<PairedDevice> {
    if (selection !is ActiveHostSelection.All || hosts.size <= 1) return hosts
    val reached = hosts.filter { snapshots[it.core]?.phase !is HostPhase.Offline }
    return reached.ifEmpty { hosts }
}

fun pendingAsks(
    snapshots: Map<String, HostSnapshot>,
    devices: List<PairedDevice>,
    selection: ActiveHostSelection,
    projectPath: String? = null,
    nowMs: Long = System.currentTimeMillis(),
): PendingAsks {
    val scopedHosts = hostsInScope(devices, selection)
    val hosts = hostsForAsks(scopedHosts, snapshots, selection)
    val showsHost = scopedHosts.size > 1
    val open =
        hosts.flatMap { device ->
            val view = snapshots[device.core]?.view ?: return@flatMap emptyList()
            val projectNames = view.workspace.projects.associate { it.path to it.name }
            val workspaceFaces = view.workspace.agents.orEmpty().associate { it.id to it.face }
            val inboxFaces = view.inbox.agents.associate { it.agentId to it.face }
            val style = view.faceStyle
            view.calls.orEmpty()
                .filter {
                    it.state == CallState.OPEN &&
                        it.forwarded == null &&
                        (projectPath == null || it.project == projectPath)
                }
                .map { call ->
                    val id = call.asker.agentId
                    val face =
                        when {
                            id.isBlank() -> null
                            id in workspaceFaces -> workspaceFaces[id]
                            id in inboxFaces -> inboxFaces[id]
                            style.on ->
                                BuddyArt.styledFace(id, style.pack, style.shape)?.let {
                                    AgentFace(it.pack, it.shape, it.color.toLong(), it.box)
                                }
                            else -> null
                        }
                    PendingAsk(
                        core = device.core,
                        call = call,
                        projectName = projectNames[call.project],
                        hostName = if (showsHost) device.name ?: device.core.take(HOST_ID_LENGTH) else null,
                        askerFace = face,
                        faceMotion = style.motion,
                    )
                }
        }
    val loaded = scopedHosts.isEmpty() || scopedHosts.any { snapshots[it.core]?.view != null }
    return PendingAsks(
        asks =
            open.filter { it.call.isShown(nowMs) }
                .sortedWith(compareByDescending<PendingAsk> { it.call.raisedAt }.thenBy { it.key }),
        snoozed =
            open.filter { it.call.isSnoozed(nowMs) }
                .sortedWith(
                    compareBy<PendingAsk> { it.call.snoozedUntil }
                        .thenByDescending { it.call.raisedAt }
                        .thenBy { it.key },
                ),
        showsHost = showsHost,
        loaded = loaded,
    )
}

private const val HOST_ID_LENGTH = 8
