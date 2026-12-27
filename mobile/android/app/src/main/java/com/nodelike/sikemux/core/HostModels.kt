package com.nodelike.sikemux.core

import androidx.compose.runtime.Immutable
import uniffi.sikemux_mobile.ConnectionInterface
import java.io.Closeable

@Immutable
data class ChatDelivery(
    val agentId: String,
    val seq: ULong,
    val changesJson: String,
    val decodedChanges: List<ChatChange>? = null,
    val decodeFailed: Boolean = false,
)

@Immutable
sealed interface HostBlocked {
    data object Unpaired : HostBlocked

    data class Outdated(val side: OutdatedSide) : HostBlocked
}

@Immutable
sealed interface HostPhase {
    data class Connecting(val problem: String? = null) : HostPhase

    data object Online : HostPhase

    data class Reconnecting(val problem: String? = null) : HostPhase

    data class Offline(
        val problem: String,
        val blocked: HostBlocked? = null,
    ) : HostPhase

    data class AuthRequired(val problem: String = "Sign in to reach this host.") : HostPhase
}

@Immutable
data class HostSnapshot(
    val core: String,
    val phase: HostPhase = HostPhase.Connecting(),
    val quietReconnect: Boolean = true,
    val view: DeviceView? = null,
    val catalog: List<CatalogAgent> = emptyList(),
    val hostInfo: HostInfo? = null,
    val lastActivityMs: Long? = null,
) {
    val isOpen: Boolean get() = phase is HostPhase.Online

    val isConnecting: Boolean
        get() = phase is HostPhase.Connecting || phase is HostPhase.Reconnecting

    val isStale: Boolean get() = !isOpen && view != null

    val blocked: HostBlocked?
        get() = (phase as? HostPhase.Offline)?.blocked

    val settled: Boolean
        get() = blocked != null || phase is HostPhase.AuthRequired
}

@Immutable
data class HostStatusSummary(
    val online: Boolean,
    val connecting: Boolean,
    val stale: Boolean,
    val unpaired: Boolean,
    val outdated: OutdatedSide?,
    val line: String,
    val facts: String,
    val problem: String?,
)

@Immutable
sealed interface ActiveHostSelection {
    data object All : ActiveHostSelection

    data class Single(val core: String) : ActiveHostSelection
}

@Immutable
data class PairedHostsState(
    val devices: List<PairedDevice> = emptyList(),
    val loaded: Boolean = false,
    val problem: String? = null,
)

data class ViewOverlay(
    val id: Long,
    val transform: (DeviceView) -> DeviceView,
    var settled: Boolean = false,
)

data class HostOverlayHandle(
    val settle: () -> Unit,
    val rollback: () -> Unit,
)

class HostWatch internal constructor(
    private var end: (() -> Unit)?,
) : Closeable {
    override fun close() {
        val action = end ?: return
        end = null
        action()
    }
}

interface HubHooks {
    fun onHostOpened(
        core: String,
        connection: ConnectionInterface,
    ) = Unit

    fun onViewReceived(
        core: String,
        view: DeviceView,
        fresh: Boolean,
    ) = Unit

    fun onHostForgotten(core: String) = Unit

    fun onDevicesReloaded(devices: List<PairedDevice>) = Unit

    companion object {
        val NoOp = object : HubHooks {}
    }
}

internal interface HostCoordinator {
    val isAwayOrBackgrounded: Boolean

    fun isForgotten(core: String): Boolean

    fun canRefreshEndpoint(excluding: Set<String>): Boolean

    fun refreshEndpoint()

    suspend fun dial(
        core: String,
        listener: uniffi.sikemux_mobile.CoreListener,
    ): ConnectionInterface

    fun onSnapshotChanged(
        core: String,
        snapshot: HostSnapshot,
    )

    fun onHostOpened(
        core: String,
        connection: ConnectionInterface,
    )

    fun onHostInfoUpdated(
        core: String,
        info: HostInfo,
    )

    fun onHostLastSeen(
        core: String,
        seenMs: Long,
    )

    fun onViewReceived(
        core: String,
        view: DeviceView,
        rawJson: String?,
        rawChanged: Boolean,
        fresh: Boolean,
    )

    fun onHostUnpaired(core: String)
}

fun summarizeHostStatus(
    snapshot: HostSnapshot,
    device: PairedDevice? = null,
    nowMs: Long = System.currentTimeMillis(),
    phoneOffline: Boolean = false,
): HostStatusSummary =
    when (val phase = snapshot.phase) {
        HostPhase.Online -> {
            val facts =
                listOfNotNull(device?.channelLabel, snapshot.view?.let(::summarizeView)).joinToString(" · ")
            val line = listOfNotNull("Online", facts.takeIf { it.isNotEmpty() }).joinToString(" · ")
            HostStatusSummary(
                online = true,
                connecting = false,
                stale = false,
                unpaired = false,
                outdated = null,
                line = line,
                facts = facts,
                problem = null,
            )
        }
        is HostPhase.Connecting -> connectingSummary(snapshot, phase.problem, device, nowMs, phoneOffline)
        is HostPhase.Reconnecting -> connectingSummary(snapshot, phase.problem, device, nowMs, phoneOffline)
        is HostPhase.AuthRequired ->
            HostStatusSummary(
                online = false,
                connecting = false,
                stale = snapshot.isStale,
                unpaired = false,
                outdated = null,
                line = "Sign in required",
                facts = "Sign in required",
                problem = phase.problem,
            )
        is HostPhase.Offline -> offlineSummary(snapshot, phase, device, nowMs, phoneOffline)
    }

private fun connectingSummary(
    snapshot: HostSnapshot,
    problem: String?,
    device: PairedDevice?,
    nowMs: Long,
    phoneOffline: Boolean,
): HostStatusSummary {
    val line =
        when {
            phoneOffline -> "Phone offline"
            problem != null -> offlineLine(device?.lastSeen, nowMs)
            snapshot.isStale || snapshot.phase is HostPhase.Reconnecting -> "Reconnecting…"
            else -> "Connecting…"
        }
    return HostStatusSummary(
        online = false,
        connecting = true,
        stale = snapshot.isStale,
        unpaired = false,
        outdated = null,
        line = line,
        facts = line,
        problem = problem,
    )
}

private fun offlineSummary(
    snapshot: HostSnapshot,
    phase: HostPhase.Offline,
    device: PairedDevice?,
    nowMs: Long,
    phoneOffline: Boolean,
): HostStatusSummary {
    val outdated = (phase.blocked as? HostBlocked.Outdated)?.side
    val unpaired = phase.blocked is HostBlocked.Unpaired
    val line =
        when {
            outdated == OutdatedSide.Host -> "Needs a newer Sikemux"
            outdated == OutdatedSide.Phone -> "Update this app to connect"
            unpaired -> "No longer knows this phone"
            phoneOffline -> "Phone offline"
            else -> offlineLine(device?.lastSeen, nowMs)
        }
    return HostStatusSummary(
        online = false,
        connecting = false,
        stale = snapshot.isStale,
        unpaired = unpaired,
        outdated = outdated,
        line = line,
        facts = line,
        problem = phase.problem,
    )
}

private fun summarizeView(view: DeviceView): String {
    val agents = view.chats.size
    val terminals = view.sessions.count { it.running }
    val parts = ArrayList<String>(2)
    if (agents > 0) parts += if (agents == 1) "1 agent" else "$agents agents"
    if (terminals > 0) parts += if (terminals == 1) "1 terminal" else "$terminals terminals"
    return if (parts.isEmpty()) "Nothing running" else parts.joinToString(" · ")
}

private fun offlineLine(
    lastSeenMs: Long?,
    nowMs: Long,
): String {
    if (lastSeenMs == null || nowMs - lastSeenMs < 60_000L) return "Asleep or offline"
    val mins = (nowMs - lastSeenMs) / 60_000L
    val ago =
        when {
            mins < 60L -> "${mins}m ago"
            mins < 24L * 60L -> "${mins / 60L}h ago"
            else -> "${mins / (24L * 60L)}d ago"
        }
    return "Asleep or offline · seen $ago"
}
