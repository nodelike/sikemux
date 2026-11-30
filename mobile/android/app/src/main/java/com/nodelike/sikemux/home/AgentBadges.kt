package com.nodelike.sikemux.home

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.AgentFace
import com.nodelike.sikemux.core.AgentGroup
import com.nodelike.sikemux.core.DeviceView
import com.nodelike.sikemux.core.HostKind
import com.nodelike.sikemux.core.InLine
import com.nodelike.sikemux.core.TurnPhase
import com.nodelike.sikemux.core.TurnState
import com.nodelike.sikemux.design.AgentBuddyMark
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.BuddyArt
import com.nodelike.sikemux.design.BuddyFace
import com.nodelike.sikemux.design.BuddyState
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxTheme
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import kotlin.math.ceil
import kotlin.math.max
import kotlin.math.roundToInt

private const val BADGE_MINUTE_MS = 60_000L
private const val BADGE_HOUR_MS = 3_600_000L
private val WAKE_DAY_FMT = DateTimeFormatter.ofPattern("EEE")

@Composable
fun SubagentCount(
    count: Int,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(
        horizontalArrangement = Arrangement.spacedBy(3.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            modifier.semantics {
                contentDescription = if (count == 1) "1 subagent running" else "$count subagents running"
            },
    ) {
        BrandMark(vector = PhoneIcons.AgentFilled, size = 11.dp, tint = palette.live)
        Text(
            text = count.toString(),
            style = typography.ui(12f, FontWeight.Medium).copy(fontFeatureSettings = "tnum"),
            color = palette.secondary,
        )
    }
}

@Composable
fun ShellCount(
    count: Int,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(
        horizontalArrangement = Arrangement.spacedBy(3.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            modifier.semantics {
                contentDescription =
                    if (count == 1) "1 shell or monitor running" else "$count shells or monitors running"
            },
    ) {
        BrandMark(vector = PhoneIcons.Command, size = 11.dp, tint = palette.warn)
        Text(
            text = count.toString(),
            style = typography.ui(12f, FontWeight.Medium).copy(fontFeatureSettings = "tnum"),
            color = palette.secondary,
        )
    }
}

@Composable
fun LinePlace(
    line: InLine,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val words = if (line.by == null) formatInLine(line.place) else line.what
    Row(
        horizontalArrangement = Arrangement.spacedBy(3.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier = modifier.semantics { contentDescription = words },
    ) {
        BrandMark(vector = PhoneIcons.Hourglass, size = 11.dp, tint = palette.warn)
        Text(
            text = words,
            style = typography.ui(12f, FontWeight.Medium).copy(fontFeatureSettings = "tnum"),
            color = palette.secondary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = if (line.by != null) Modifier.widthIn(max = 56.dp) else Modifier,
        )
    }
}

@Composable
fun WakeTime(
    atMs: Long,
    nowMs: Long,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val left = max(0L, atMs - nowMs)
    val words =
        when {
            left < BADGE_HOUR_MS -> "${max(1L, ceil(left.toDouble() / BADGE_MINUTE_MS).toLong())}m"
            left < 24L * BADGE_HOUR_MS -> "${max(1, (left.toDouble() / BADGE_HOUR_MS).roundToInt())}h"
            else -> Instant.ofEpochMilli(atMs).atZone(ZoneId.systemDefault()).format(WAKE_DAY_FMT)
        }
    Row(
        horizontalArrangement = Arrangement.spacedBy(3.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier = modifier.semantics { contentDescription = "Snoozed, wakes in $words" },
    ) {
        BrandMark(vector = PhoneIcons.Clock, size = 11.dp, tint = palette.tertiary)
        Text(
            text = words,
            style = typography.ui(12f, FontWeight.Medium).copy(fontFeatureSettings = "tnum"),
            color = palette.tertiary,
        )
    }
}

@Composable
fun HostTag(
    name: String,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val shape = RoundedCornerShape(SikemuxRadius.chip)
    Box(
        modifier =
            modifier
                .widthIn(max = 88.dp)
                .clip(shape)
                .background(palette.overlay)
                .border(1.dp, palette.border, shape)
                .padding(horizontal = 5.dp, vertical = 1.5.dp),
    ) {
        Text(
            text = name,
            style = typography.ui(10f, FontWeight.Medium),
            color = palette.secondary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

@Composable
fun AgentFaceMark(
    provider: String,
    modifier: Modifier = Modifier,
    chief: Boolean = false,
    faded: Boolean = false,
    size: Dp = 20.dp,
    face: AgentFace? = null,
    agentId: String? = null,
    view: DeviceView? = null,
    turn: TurnState? = null,
    group: AgentGroup? = null,
    asking: Boolean = false,
    moves: Boolean = view?.faceStyle?.motion ?: false,
) {
    val resolved = resolveAgentBuddyFace(face = face, agentId = agentId, view = view)
    val state = buddyStateOf(turn = turn, group = group, asking = asking)
    AgentBuddyMark(
        provider = provider,
        face = resolved,
        modifier = modifier,
        chief = chief,
        state = state,
        moves = moves && !faded,
        faded = faded,
        size = size,
    )
}

internal fun resolveAgentBuddyFace(
    face: AgentFace?,
    agentId: String?,
    view: DeviceView?,
): BuddyFace? {
    val direct = face?.toBuddyFace()
    if (direct != null) return direct
    if (agentId == null || view == null) return null
    val listed = view.workspace.agents.orEmpty().firstOrNull { it.id == agentId }
    val shown = view.inbox.agents.firstOrNull { it.agentId == agentId }
    return when {
        listed != null -> listed.face?.toBuddyFace()
        shown != null -> shown.face?.toBuddyFace()
        view.faceStyle.on -> BuddyArt.styledFace(agentId, view.faceStyle.pack, view.faceStyle.shape)
        else -> null
    }
}

private fun AgentFace.toBuddyFace(): BuddyFace = BuddyFace(pack, shape, color.toInt(), box)

internal fun buddyStateOf(
    turn: TurnState?,
    group: AgentGroup?,
    asking: Boolean = false,
): BuddyState {
    if (asking) return BuddyState.Waiting
    if (turn != null) {
        if (turn.seen == true) return BuddyState.Idle
        return when (turn.state) {
            TurnPhase.WORKING -> BuddyState.Working
            TurnPhase.NEEDS_YOU -> BuddyState.Waiting
            TurnPhase.DONE -> BuddyState.Done
            TurnPhase.FAILED -> BuddyState.Error
            else -> BuddyState.Idle
        }
    }
    return when (group) {
        AgentGroup.BLOCKED -> BuddyState.Waiting
        AgentGroup.WORKING -> BuddyState.Working
        AgentGroup.DONE -> BuddyState.Done
        else -> BuddyState.Idle
    }
}

@Composable
fun DeviceKindIcon(
    kind: HostKind,
    modifier: Modifier = Modifier,
    size: Dp = 20.dp,
    tint: Color = SikemuxTheme.palette.ink,
) {
    val vector =
        when (kind) {
            HostKind.Laptop -> PhoneIcons.Laptop
            HostKind.Desktop -> PhoneIcons.DrawnDesktop
            HostKind.Mini -> PhoneIcons.DrawnMini
        }
    BrandMark(vector = vector, size = size, tint = tint, modifier = modifier)
}

private fun formatInLine(place: Long): String {
    if (place <= 1L) return "next in line"
    val mod100 = place % 100L
    val suffix =
        if (mod100 in 11L..13L) {
            "th"
        } else {
            when (place % 10L) {
                1L -> "st"
                2L -> "nd"
                3L -> "rd"
                else -> "th"
            }
        }
    return "$place$suffix in line"
}
