package com.nodelike.sikemux.home

import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.ReadOnlyComposable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.nodelike.sikemux.core.LimitSignal
import com.nodelike.sikemux.core.LimitsStore
import com.nodelike.sikemux.core.limitAccounts
import com.nodelike.sikemux.core.limitSignalFor
import com.nodelike.sikemux.core.tightestLimit
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.IconActionButton
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.StatusDot
import com.nodelike.sikemux.design.rememberMinuteClockMs
import com.nodelike.sikemux.haptics.LocalHaptics
import kotlin.math.roundToInt

private const val FULL_TURN = 360f
private const val SPIN_MS = 900

@Composable
internal fun LimitsHeaderButton(
    store: LimitsStore,
    coreFilter: String?,
    onClick: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val haptics = LocalHaptics.current
    val state by store.state.collectAsState()
    val nowMs = rememberMinuteClockMs()
    val tightest =
        remember(state.byHost, coreFilter, nowMs) {
            val cores = coreFilter?.let(::listOf) ?: state.byHost.keys
            tightestLimit(limitAccounts(state.byHost, cores), nowMs)
        }
    val signal = limitSignalFor(tightest ?: 0.0)
    val tint = if (signal == LimitSignal.Calm) palette.tertiary else limitInk(signal)
    val description =
        if (tightest != null && signal != LimitSignal.Calm) {
            "Plan limits, ${tightest.roundToInt()} percent used"
        } else {
            "Plan limits"
        }

    IconActionButton(
        onClick = {
            haptics.select()
            onClick()
        },
        contentDescription = description,
        tint = tint,
    ) {
        BrandMark(vector = PhoneIcons.Gauge, size = 19.dp, tint = tint)
    }
}

@Composable
internal fun LimitsHostFilterBar(
    hosts: List<UnifiedHostEntry>,
    selectedCore: String?,
    onSelect: (String?) -> Unit,
) {
    val haptics = LocalHaptics.current
    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .fillMaxWidth()
                .horizontalScroll(rememberScrollState())
                .padding(bottom = SikemuxSpace.s2h),
    ) {
        LimitsFilterChip(
            label = "All",
            selected = selectedCore == null,
            dotColor = null,
            onClick = {
                haptics.select()
                onSelect(null)
            },
        )
        hosts.forEach { host ->
            val dotColor =
                when {
                    host.showOnline -> SikemuxTheme.palette.live
                    host.connecting -> SikemuxTheme.palette.warn
                    else -> SikemuxTheme.palette.tertiary
                }
            LimitsFilterChip(
                label = host.name,
                selected = selectedCore == host.core,
                dotColor = dotColor,
                onClick = {
                    haptics.select()
                    onSelect(host.core)
                },
            )
        }
    }
}

@Composable
private fun LimitsFilterChip(
    label: String,
    selected: Boolean,
    dotColor: Color?,
    onClick: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val shape = RoundedCornerShape(SikemuxRadius.control)
    Row(
        horizontalArrangement = Arrangement.spacedBy(6.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .defaultMinSize(minHeight = 32.dp)
                .clip(shape)
                .background(if (selected) palette.active else Color.Transparent)
                .border(1.dp, if (selected) palette.borderStrong else palette.border, shape)
                .clickable(
                    role = Role.Tab,
                    interactionSource = remember { MutableInteractionSource() },
                    indication = null,
                    onClick = onClick,
                )
                .semantics { this.selected = selected }
                .padding(horizontal = SikemuxSpace.s3),
    ) {
        if (dotColor != null) {
            StatusDot(color = dotColor, size = 6.dp)
        }
        Text(
            text = label,
            style = typography.ui(13f, FontWeight.Medium),
            color = if (selected) palette.ink else palette.secondary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

/** How wide a limit's column is, in the list and over it. */
internal val LimitColumn = 62.dp

@Composable
internal fun LimitColumnHeads(modifier: Modifier = Modifier) {
    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        modifier = modifier.clearAndSetSemantics { },
    ) {
        LimitCaps("SESSION", Modifier.width(LimitColumn))
        LimitCaps("WEEK", Modifier.width(LimitColumn))
    }
}

@Composable
internal fun LimitCaps(
    text: String,
    modifier: Modifier = Modifier,
    align: TextAlign = TextAlign.End,
) {
    Text(
        text = text,
        style = SikemuxTheme.typography.ui(10.5f, FontWeight.SemiBold).copy(letterSpacing = 0.85.sp),
        color = SikemuxTheme.palette.tertiary,
        textAlign = align,
        maxLines = 1,
        softWrap = false,
        modifier = modifier,
    )
}

/** The ink of a percent used: quiet until a limit runs low. */
@Composable
@ReadOnlyComposable
internal fun limitInk(signal: LimitSignal): Color =
    when (signal) {
        LimitSignal.Danger -> SikemuxTheme.palette.danger
        LimitSignal.Warn -> SikemuxTheme.palette.warn
        LimitSignal.Calm -> SikemuxTheme.palette.ink
    }

@Composable
internal fun LimitPercent(used: Double) {
    Text(
        text = "${used.roundToInt()}%",
        style = SikemuxTheme.typography.ui(14.5f, FontWeight.SemiBold).copy(fontFeatureSettings = "tnum"),
        color = limitInk(limitSignalFor(used)),
        maxLines = 1,
    )
}

@Composable
internal fun LimitsRefreshButton(
    refreshing: Boolean,
    enabled: Boolean,
    onClick: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val haptics = LocalHaptics.current
    val tint = if (refreshing) palette.secondary else palette.tertiary
    IconActionButton(
        onClick = {
            haptics.select()
            onClick()
        },
        contentDescription = "Refresh plan limits",
        enabled = enabled && !refreshing,
        tint = tint,
        modifier = Modifier.offset(x = SikemuxSpace.s3),
    ) {
        val spin =
            if (refreshing && !SikemuxTheme.reducedMotion) {
                rememberInfiniteTransition(label = "limitsRefresh").animateFloat(
                    initialValue = 0f,
                    targetValue = FULL_TURN,
                    animationSpec = infiniteRepeatable(tween(SPIN_MS, easing = LinearEasing)),
                    label = "limitsRefreshSpin",
                )
            } else {
                null
            }
        BrandMark(
            vector = PhoneIcons.Refresh,
            size = 16.dp,
            tint = tint,
            modifier = Modifier.graphicsLayer { rotationZ = spin?.value ?: 0f },
        )
    }
}
