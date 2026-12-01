package com.nodelike.sikemux.home

import androidx.compose.runtime.Immutable
import com.nodelike.sikemux.asks.waiting
import com.nodelike.sikemux.auth.DevicePlatform
import com.nodelike.sikemux.core.BuildChannel
import com.nodelike.sikemux.core.DeviceView
import com.nodelike.sikemux.core.FoundLine
import com.nodelike.sikemux.core.HostKind
import com.nodelike.sikemux.core.HostSnapshot
import com.nodelike.sikemux.core.HostStatusSummary
import com.nodelike.sikemux.core.PairedDevice
import com.nodelike.sikemux.core.PaneCoverage
import com.nodelike.sikemux.core.PanePattern
import com.nodelike.sikemux.core.PersonCall
import com.nodelike.sikemux.core.TurnPhase
import com.nodelike.sikemux.design.BackdropCoverage
import com.nodelike.sikemux.design.BackdropLook
import com.nodelike.sikemux.design.BackdropPattern
import com.nodelike.sikemux.design.parsePaletteColor
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.util.Locale
import com.nodelike.sikemux.core.BackdropLook as WireBackdropLook

@Immutable
enum class HomeTab(
    val key: String,
    val label: String,
) {
    Agents("agents", "Agents"),
    Terminals("terminals", "Terminals"),
    Asks("calls", "Asks"),
    Artifacts("pages", "Artifacts"),
    ;

    companion object {
        fun fromKey(key: String?): HomeTab =
            when (key) {
                "terminals" -> Terminals
                "calls", "asks" -> Asks
                "pages", "artifacts" -> Artifacts
                else -> Agents
            }
    }
}

@Immutable
data class AccountHostInfo(
    val key: String,
    val name: String,
    val channel: BuildChannel? = null,
    val platform: DevicePlatform? = null,
) {
    val hostKind: HostKind
        get() = resolveHostKind(platform = platform)
}

@Immutable
data class AccountHostsState(
    val hosts: List<AccountHostInfo> = emptyList(),
    val loaded: Boolean = false,
    val problem: String? = null,
    val accountLabel: String? = null,
    val accountImageUrl: String? = null,
)

@Immutable
data class HomeCallbacks(
    val onOpenChat: (core: String, agentId: String, pendingFind: FoundLine?) -> Unit = { _, _, _ -> },
    val onOpenNewChat: (core: String, projectId: String?) -> Unit = { _, _ -> },
    val onOpenAsk: (core: String, callId: String) -> Unit = { _, _ -> },
    val onOpenArtifact: (core: String, pageId: String) -> Unit = { _, _ -> },
    val onOpenAccount: () -> Unit = {},
    val onOpenPairing: (core: String) -> Unit = {},
    val onOpenHostSignIn: (code: String?) -> Unit = {},
    val onRetryAccountHosts: () -> Unit = {},
    val onUpdateAction: () -> Unit = {},
    val onUpdateDismiss: () -> Unit = {},
)

@Immutable
data class UnifiedHostEntry(
    val core: String,
    val name: String,
    val device: PairedDevice,
    val snapshot: HostSnapshot,
    val status: HostStatusSummary,
    val showOnline: Boolean,
    val connecting: Boolean,
    val hostKind: HostKind =
        resolveHostKind(
            viewKind = snapshot.view?.hostKind,
            infoKind = snapshot.hostInfo?.kind,
            savedKind = device.hostKind,
            model = device.model,
        ),
) {
    val view: DeviceView? get() = snapshot.view
    val stale: Boolean get() = !showOnline && snapshot.view != null
    val full: Boolean get() = device.access == com.nodelike.sikemux.core.DeviceAccess.FULL
}

fun resolveHostKind(
    viewKind: HostKind? = null,
    infoKind: HostKind? = null,
    savedKind: HostKind? = null,
    platform: DevicePlatform? = null,
    model: String? = null,
): HostKind {
    val fromCore =
        viewKind?.takeIf { it != HostKind.UNKNOWN }
            ?: infoKind?.takeIf { it != HostKind.UNKNOWN }
            ?: savedKind?.takeIf { it != HostKind.UNKNOWN }
    if (fromCore != null) return fromCore
    val hostModel = model?.takeIf { it.isNotBlank() }
    if (platform != null && platform != DevicePlatform.Unknown) {
        return when {
            platform != DevicePlatform.Macos -> HostKind.SERVER
            hostModel != null && !hostModel.contains("book", ignoreCase = true) -> HostKind.SERVER
            else -> HostKind.LAPTOP
        }
    }
    if (hostModel != null) {
        return if (hostModel.contains("book", ignoreCase = true)) HostKind.LAPTOP else HostKind.SERVER
    }
    return HostKind.LAPTOP
}

@Immutable
data class HostActivityCounts(
    val asks: Int = 0,
    val working: Int = 0,
)

fun openCallsOf(view: DeviceView?): List<PersonCall> = view?.calls?.filter { it.waiting }.orEmpty()

fun summarizeHostView(view: DeviceView): String {
    val agents = view.chats.size
    val terminals = view.sessions.count { it.running }
    val parts = mutableListOf<String>()
    if (agents > 0) parts += if (agents == 1) "1 agent" else "$agents agents"
    if (terminals > 0) parts += if (terminals == 1) "1 terminal" else "$terminals terminals"
    return if (parts.isEmpty()) "Nothing running" else parts.joinToString(" · ")
}

fun hostActivityCounts(view: DeviceView?): HostActivityCounts {
    if (view == null) return HostActivityCounts()
    val calls = openCallsOf(view)
    val callAgents = calls.map { it.asker.agentId }.toHashSet()
    val blocked =
        view.inbox.agents.count { agent ->
            val needsInput =
                agent.group == com.nodelike.sikemux.core.AgentGroup.BLOCKED ||
                    agent.turn?.state == TurnPhase.NEEDS_YOU
            agent.snoozedUntil == null && agent.settledAt == null && needsInput && agent.agentId !in callAgents
        }
    return HostActivityCounts(
        asks = calls.size + blocked,
        working = view.inbox.working.toInt().coerceAtLeast(0),
    )
}

fun projectOf(
    view: DeviceView,
    agentId: String,
): String? = view.inbox.agents.firstOrNull { it.agentId == agentId }?.project

fun providerLabel(provider: String): String =
    when (provider.lowercase(Locale.US)) {
        "claude" -> "Claude"
        "codex" -> "Codex"
        "pi" -> "Pi"
        "opencode" -> "OpenCode"
        "omp" -> "OMP"
        "grok" -> "Grok"
        "muse" -> "Muse"
        "antigravity" -> "Antigravity"
        "hermes" -> "Hermes"
        else -> provider.replaceFirstChar { if (it.isLowerCase()) it.titlecase(Locale.US) else it.toString() }
    }

private val CLOCK_SHORT_FMT = DateTimeFormatter.ofPattern("h:mm a")
private val DAY_SHORT_FMT = DateTimeFormatter.ofPattern("EEE")

fun formatClockShort(
    atMs: Long,
    nowMs: Long = System.currentTimeMillis(),
): String {
    val zone = ZoneId.systemDefault()
    val at = Instant.ofEpochMilli(atMs).atZone(zone)
    val now = Instant.ofEpochMilli(nowMs).atZone(zone)
    val timeText = at.format(CLOCK_SHORT_FMT)
    if (at.toLocalDate() == now.toLocalDate()) return timeText
    return "${at.format(DAY_SHORT_FMT)} $timeText"
}

fun resolveBackdropLook(wire: WireBackdropLook?): BackdropLook {
    if (wire == null) return BackdropLook.Standard
    val dark = wire.inks.getOrNull(0)?.let(::parsePaletteColor)
    val mid = wire.inks.getOrNull(1)?.let(::parsePaletteColor)
    val light = wire.inks.getOrNull(2)?.let(::parsePaletteColor)
    val pattern =
        when (wire.pattern) {
            PanePattern.BAYER2 -> BackdropPattern.Bayer2
            PanePattern.BAYER4 -> BackdropPattern.Bayer4
            PanePattern.BAYER8, PanePattern.UNKNOWN -> BackdropPattern.Bayer8
            PanePattern.NOISE -> BackdropPattern.Noise
        }
    val coverage =
        when (wire.coverage) {
            PaneCoverage.FULL -> BackdropCoverage.Full
            PaneCoverage.BAND, PaneCoverage.UNKNOWN -> BackdropCoverage.Band
        }
    return BackdropLook(
        strength = wire.strength.toFloat(),
        inkDark = dark,
        inkMiddle = mid,
        inkLight = light,
        hasCustomInks = dark != null || mid != null || light != null,
        ownColours = wire.ownColours,
        pattern = pattern,
        dotSize = wire.dotSize.toFloat(),
        contrast = wire.contrast.toFloat(),
        brightness = wire.brightness.toFloat(),
        glow = wire.glow.toFloat(),
        glowSize = wire.glowSize.toFloat(),
        coverage = coverage,
    )
}
