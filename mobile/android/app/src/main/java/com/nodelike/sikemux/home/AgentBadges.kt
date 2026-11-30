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
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.HostKind
import com.nodelike.sikemux.core.InLine
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxMark
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxTheme
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.util.Locale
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
) {
    val palette = SikemuxTheme.palette
    val contentModifier = if (faded) modifier.alpha(0.55f) else modifier
    if (chief) {
        Box(contentAlignment = Alignment.Center, modifier = contentModifier.size(size)) {
            SikemuxMark(size = size * 0.9f, tint = palette.accent)
        }
        return
    }
    val vector = PhoneIcons.agentMark(provider.lowercase(Locale.US))
    if (vector != null) {
        val tint = if (PhoneIcons.isMulticolor(vector.name)) null else palette.secondary
        BrandMark(vector = vector, size = size, tint = tint, modifier = contentModifier)
    } else {
        BrandMark(vector = PhoneIcons.Agent, size = size * 0.85f, tint = palette.secondary, modifier = contentModifier)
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
