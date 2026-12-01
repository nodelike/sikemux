package com.nodelike.sikemux.home

import androidx.compose.runtime.Immutable
import com.nodelike.sikemux.core.AgentParams
import com.nodelike.sikemux.core.DeviceAccess
import com.nodelike.sikemux.core.DeviceView
import com.nodelike.sikemux.core.HostCalls
import com.nodelike.sikemux.core.HostOverlayHandle
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.PhoneCall
import com.nodelike.sikemux.core.RemoteAgent
import com.nodelike.sikemux.core.problemOf
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch

private const val FULL_SWIPE_VELOCITY_PX = -1400f
private const val REVEAL_VELOCITY_PX = -650f
private const val FULL_SWIPE_VELOCITY_RATIO = 0.7f
private const val REVEAL_HOLD_RATIO = 0.45f
private const val REVEAL_FLING_RATIO = 0.2f

@Immutable
data class CloseAgentTarget(
    val rowKey: String,
    val core: String,
    val displayCore: String,
    val agentId: String,
    val displayName: String,
    val detailLabel: String?,
    val hostName: String,
) {
    val confirmTitle: String
        get() = "Close $displayName?"

    val confirmBody: String
        get() =
            if (detailLabel != null) {
                "$detailLabel stops if running and closes on $hostName."
            } else {
                "$displayName stops if running and closes on $hostName."
            }
}

enum class SwipeReleaseOutcome {
    SnapClosed,
    RevealAction,
    ConfirmClose,
}

@Immutable
data class SwipeCloseCoordinatorState(
    val revealedKey: String? = null,
    val confirming: CloseAgentTarget? = null,
) {
    fun onRevealChange(
        rowKey: String,
        revealed: Boolean,
    ): SwipeCloseCoordinatorState =
        if (revealed) {
            copy(revealedKey = rowKey)
        } else if (revealedKey == rowKey) {
            copy(revealedKey = null)
        } else {
            this
        }

    fun onRequestConfirm(target: CloseAgentTarget): SwipeCloseCoordinatorState =
        SwipeCloseCoordinatorState(revealedKey = target.rowKey, confirming = target)

    fun onCancelConfirm(): SwipeCloseCoordinatorState = SwipeCloseCoordinatorState()

    fun onCommitClose(): SwipeCloseCoordinatorState = SwipeCloseCoordinatorState()
}

fun formatCloseAgentLabels(
    name: String?,
    title: String?,
): Pair<String, String?> {
    val trimmedName = name?.trim()?.takeIf { it.isNotEmpty() }
    val trimmedTitle = title?.trim()?.takeIf { it.isNotEmpty() }
    if (trimmedName != null) {
        val handle = atHandle(trimmedName)
        val detail =
            trimmedTitle?.takeIf {
                !it.equals(trimmedName, ignoreCase = true) && !it.equals(handle, ignoreCase = true)
            }
        return handle to detail
    }
    if (trimmedTitle != null) return trimmedTitle to null
    return "this agent" to null
}

fun resolveCloseAgentTarget(
    rowKey: String,
    entry: UnifiedItem,
    hostOnline: Boolean,
    remoteHostFull: Boolean,
    remoteHostOnline: Boolean,
    remoteHostName: String?,
): CloseAgentTarget? {
    val worker = entry.worker
    if (worker != null) {
        return resolveWorkerCloseTarget(
            rowKey = rowKey,
            displayCore = entry.host.core,
            worker = worker,
            remoteHostFull = remoteHostFull,
            remoteHostOnline = remoteHostOnline,
            remoteHostName = remoteHostName,
        )
    }
    return resolveLocalCloseTarget(rowKey = rowKey, entry = entry, hostOnline = hostOnline)
}

private fun resolveWorkerCloseTarget(
    rowKey: String,
    displayCore: String,
    worker: RemoteAgent,
    remoteHostFull: Boolean,
    remoteHostOnline: Boolean,
    remoteHostName: String?,
): CloseAgentTarget? {
    if (worker.chief == true || !worker.reachable) return null
    if (!remoteHostFull || !remoteHostOnline) return null
    val (display, detail) = formatCloseAgentLabels(worker.name, worker.title)
    return CloseAgentTarget(
        rowKey = rowKey,
        core = worker.hostId,
        displayCore = displayCore,
        agentId = worker.agentId,
        displayName = display,
        detailLabel = detail,
        hostName = remoteHostName ?: worker.host,
    )
}

private fun resolveLocalCloseTarget(
    rowKey: String,
    entry: UnifiedItem,
    hostOnline: Boolean,
): CloseAgentTarget? {
    val agent = entry.agent ?: return null
    if (agent.chief == true || !entry.host.full) return null
    if (entry.host.stale || !hostOnline) return null
    val (display, detail) = formatCloseAgentLabels(agent.name, agent.title)
    return CloseAgentTarget(
        rowKey = rowKey,
        core = entry.host.core,
        displayCore = entry.host.core,
        agentId = agent.agentId,
        displayName = display,
        detailLabel = detail,
        hostName = entry.host.name,
    )
}

internal fun resolveCloseAgentTarget(
    rowKey: String,
    entry: UnifiedItem,
    hub: Hub,
): CloseAgentTarget? {
    val hostOnline = hub.live(entry.host.core).connection != null
    val worker = entry.worker
    val remoteDevice = worker?.let { hub.device(it.hostId) }
    val remoteHostFull = remoteDevice?.access == DeviceAccess.FULL
    val remoteHostOnline = worker != null && hub.live(worker.hostId).connection != null
    return resolveCloseAgentTarget(
        rowKey = rowKey,
        entry = entry,
        hostOnline = hostOnline,
        remoteHostFull = remoteHostFull,
        remoteHostOnline = remoteHostOnline,
        remoteHostName = remoteDevice?.displayName,
    )
}

fun clampSwipeOffset(
    rawOffsetPx: Float,
    maxPullPx: Float,
): Float = rawOffsetPx.coerceIn(-maxPullPx.coerceAtLeast(0f), 0f)

fun resolveSwipeRelease(
    offsetPx: Float,
    velocityX: Float,
    revealWidthPx: Float,
    confirmThresholdPx: Float,
): SwipeReleaseOutcome {
    val pulled = -offsetPx
    val pastConfirm =
        pulled >= confirmThresholdPx ||
            (pulled >= revealWidthPx * FULL_SWIPE_VELOCITY_RATIO && velocityX <= FULL_SWIPE_VELOCITY_PX)
    if (pastConfirm) return SwipeReleaseOutcome.ConfirmClose
    val pastReveal =
        pulled >= revealWidthPx * REVEAL_HOLD_RATIO ||
            (pulled >= revealWidthPx * REVEAL_FLING_RATIO && velocityX <= REVEAL_VELOCITY_PX)
    if (pastReveal) return SwipeReleaseOutcome.RevealAction
    return SwipeReleaseOutcome.SnapClosed
}

fun removeAgentFromView(
    view: DeviceView,
    agentId: String,
): DeviceView {
    val nextAgents = view.inbox.agents.filterNot { it.agentId == agentId }
    val nextRemote = view.inbox.remoteAgents.filterNot { it.agentId == agentId }
    val nextChats = view.chats.filterNot { it.agentId == agentId }
    if (nextAgents.size == view.inbox.agents.size &&
        nextRemote.size == view.inbox.remoteAgents.size &&
        nextChats.size == view.chats.size
    ) {
        return view
    }
    return view.copy(
        chats = nextChats,
        inbox = view.inbox.copy(agents = nextAgents, remoteAgents = nextRemote),
    )
}

internal fun performCloseAgent(
    scope: CoroutineScope,
    hub: Hub,
    toast: AwayToastController,
    target: CloseAgentTarget,
    onErrorHaptic: () -> Unit,
) {
    val conn = hub.live(target.core).connection
    if (conn == null) {
        onErrorHaptic()
        toast.show(AwayNoteState(text = "Not connected to ${target.hostName}.", failed = true))
        return
    }
    val overlays = mutableListOf<HostOverlayHandle>()
    overlays += hub.applyOverlay(target.core) { view -> removeAgentFromView(view, target.agentId) }
    if (target.displayCore != target.core) {
        overlays += hub.applyOverlay(target.displayCore) { view -> removeAgentFromView(view, target.agentId) }
    }
    toast.show(AwayNoteState(text = "Closed ${target.displayName}"))
    scope.launch {
        try {
            HostCalls.invoke(conn, PhoneCall.CloseChat, AgentParams(agentId = target.agentId))
            overlays.forEach { it.settle() }
        } catch (error: Throwable) {
            overlays.forEach { it.rollback() }
            onErrorHaptic()
            toast.show(AwayNoteState(text = problemOf(error), failed = true))
        }
    }
}
