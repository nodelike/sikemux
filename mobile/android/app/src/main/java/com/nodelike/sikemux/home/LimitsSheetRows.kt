package com.nodelike.sikemux.home

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.LimitSignal
import com.nodelike.sikemux.core.LimitWindowDisplay
import com.nodelike.sikemux.core.LimitsStore
import com.nodelike.sikemux.core.ResetFeedback
import com.nodelike.sikemux.core.ResetKind
import com.nodelike.sikemux.core.Resets
import com.nodelike.sikemux.core.formatAgeShort
import com.nodelike.sikemux.core.formatResetCountdown
import com.nodelike.sikemux.core.formatResetUseBy
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.IconActionButton
import com.nodelike.sikemux.design.InsetDivider
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxChip
import com.nodelike.sikemux.design.SikemuxPalette
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.StatusDot
import com.nodelike.sikemux.haptics.LocalHaptics
import kotlin.math.max
import kotlin.math.roundToInt

@Composable
internal fun LimitsHeaderButton(
    store: LimitsStore,
    coreFilter: String?,
    onClick: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val haptics = LocalHaptics.current
    val state by store.state.collectAsState()
    val nowMs = System.currentTimeMillis()
    val tightest = remember(state.byHost, coreFilter, nowMs) { state.tightestActivePercent(nowMs, coreFilter) }
    val signal = remember(state.byHost, coreFilter, nowMs) { state.signalAt(nowMs, coreFilter) }
    val tint =
        when (signal) {
            LimitSignal.Danger -> palette.danger
            LimitSignal.Warn -> palette.warn
            LimitSignal.Calm -> palette.tertiary
        }
    val description =
        if (tightest != null && signal != LimitSignal.Calm) {
            "Usage limits, ${tightest.roundToInt()} percent used"
        } else {
            "Usage limits"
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
                .padding(bottom = SikemuxSpace.s2),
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
                .defaultMinSize(minHeight = 30.dp)
                .clip(shape)
                .background(if (selected) palette.active else palette.raised)
                .border(1.dp, if (selected) palette.borderSelected else palette.border, shape)
                .clickable(
                    role = Role.Tab,
                    interactionSource = remember { MutableInteractionSource() },
                    indication = null,
                    onClick = onClick,
                )
                .semantics { this.selected = selected }
                .padding(horizontal = 10.dp, vertical = 5.dp),
    ) {
        if (dotColor != null) {
            StatusDot(color = dotColor, size = 6.dp)
        }
        Text(
            text = label,
            style = typography.ui(12.5f, if (selected) FontWeight.SemiBold else FontWeight.Medium),
            color = if (selected) palette.ink else palette.secondary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

@Composable
internal fun LimitWindowRow(
    window: LimitWindowDisplay,
    labelWidth: Dp,
    reserveCountdown: Boolean,
    stale: Boolean,
    readAtMs: Long?,
    nowMs: Long,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val percentColor =
        when (window.signal) {
            LimitSignal.Danger -> palette.danger
            LimitSignal.Warn -> palette.warn
            LimitSignal.Calm -> palette.ink
        }
    val countdown =
        when {
            window.pastReset && stale && readAtMs != null -> formatAgeShort(readAtMs, nowMs)
            window.pastReset -> "Reset"
            else -> formatResetCountdown(window.resetsAtMs, nowMs)
        }

    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.fillMaxWidth().padding(vertical = 3.dp),
    ) {
        Text(
            text = window.label,
            style = typography.ui(12f, FontWeight.Medium),
            color = palette.secondary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.width(labelWidth),
        )
        LimitTickRuler(
            fraction = window.fraction,
            signal = window.signal,
            modifier = Modifier.weight(1f),
        )
        Text(
            text = "${window.roundedPercent}%",
            style = typography.ui(12.5f, FontWeight.SemiBold).copy(fontFeatureSettings = "tnum"),
            color = percentColor,
            textAlign = TextAlign.End,
            maxLines = 1,
            modifier = Modifier.widthIn(min = 34.dp),
        )
        if (countdown.isNotEmpty() || reserveCountdown) {
            Text(
                text = countdown,
                style = typography.ui(11.5f).copy(fontFeatureSettings = "tnum"),
                color = palette.tertiary,
                textAlign = TextAlign.End,
                maxLines = 1,
                modifier = Modifier.widthIn(min = 44.dp),
            )
        }
    }
}

@Composable
internal fun LimitTickRuler(
    fraction: Float,
    signal: LimitSignal,
    modifier: Modifier = Modifier,
    height: Dp = 14.dp,
) {
    val palette = SikemuxTheme.palette
    val litColor = tickSignalColor(signal, palette)
    val unlitColor = palette.ink.copy(alpha = 0.11f)

    Canvas(modifier = modifier.height(height)) {
        val stepPx = 4.dp.toPx()
        val strokePx = 1.5.dp.toPx()
        val count = max(1, ((size.width - strokePx) / stepPx).toInt() + 1)
        val rawLit = (count * fraction.coerceIn(0f, 1f)).roundToInt()
        val litCount = if (fraction > 0.005f) max(1, rawLit) else 0
        val topY = strokePx / 2f
        val bottomY = size.height - strokePx / 2f
        for (i in 0 until count) {
            val x = strokePx / 2f + i * stepPx
            if (x > size.width) break
            drawLine(
                color = if (i < litCount) litColor else unlitColor,
                start = Offset(x, topY),
                end = Offset(x, bottomY),
                strokeWidth = strokePx,
                cap = StrokeCap.Round,
            )
        }
    }
}

private fun tickSignalColor(
    signal: LimitSignal,
    palette: SikemuxPalette,
): Color =
    when (signal) {
        LimitSignal.Danger -> palette.danger
        LimitSignal.Warn -> palette.warn
        LimitSignal.Calm -> palette.ink.copy(alpha = 0.62f)
    }

@Composable
internal fun ResetOfferStrip(
    core: String,
    launcher: String,
    resets: Resets,
    canReset: Boolean,
    resettingKey: String?,
    feedback: ResetFeedback?,
    armedKey: String?,
    onArm: (String?) -> Unit,
    onConfirm: (ResetKind) -> Unit,
) {
    val visibleKinds = resets.kinds.filter { it.left > 0L }
    if (visibleKinds.isEmpty()) return

    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val haptics = LocalHaptics.current

    Column(modifier = Modifier.fillMaxWidth()) {
        InsetDivider(insetStart = 0.dp, modifier = Modifier.padding(vertical = SikemuxSpace.s2))
        visibleKinds.forEach { kind ->
            val key = LimitsStore.resetKey(core, launcher, kind.id)
            val isBusy = resettingKey == key
            val isArmed = armedKey == key
            val isUsable = canReset && kind.usable != false
            val useByText = kind.useBy?.let(::formatResetUseBy).orEmpty()
            val detail =
                listOfNotNull(
                    "${kind.label} ×${kind.left}",
                    useByText.takeIf(String::isNotEmpty),
                ).joinToString(" · ")

            Row(
                horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier.fillMaxWidth().padding(vertical = 2.dp),
            ) {
                Text(
                    text = detail,
                    style = typography.ui(12f, FontWeight.Medium),
                    color = palette.secondary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f),
                )
                when {
                    isBusy ->
                        CircularProgressIndicator(
                            color = palette.secondary,
                            strokeWidth = 2.dp,
                            modifier = Modifier.size(18.dp),
                        )
                    isArmed -> {
                        SikemuxChip(
                            title = "Cancel",
                            onClick = {
                                haptics.select()
                                onArm(null)
                            },
                        )
                        SikemuxChip(
                            title = "Reset",
                            primary = true,
                            onClick = {
                                haptics.askApprove()
                                onArm(null)
                                onConfirm(kind)
                            },
                        )
                    }
                    isUsable ->
                        SikemuxChip(
                            title = "Use",
                            onClick = {
                                haptics.select()
                                onArm(key)
                            },
                        )
                }
            }
            if (feedback != null && feedback.key == key) {
                Text(
                    text = feedback.message,
                    style = typography.ui(11.5f, FontWeight.Medium),
                    color = if (feedback.isError) palette.danger else palette.live,
                    modifier = Modifier.padding(top = 2.dp),
                )
            }
        }
    }
}
