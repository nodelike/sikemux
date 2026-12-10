package com.nodelike.sikemux.home

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.EnterTransition
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.SizeTransform
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.CompactLimitEntry
import com.nodelike.sikemux.core.HostAccountUsage
import com.nodelike.sikemux.core.LimitSignal
import com.nodelike.sikemux.core.LimitWindowDisplay
import com.nodelike.sikemux.core.LimitsState
import com.nodelike.sikemux.core.ResetKind
import com.nodelike.sikemux.core.accountMarbleSeed
import com.nodelike.sikemux.core.safeAccountName
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxPalette
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics

private val RAIL_ROW_HEIGHT = 44.dp
private val RAIL_NAME_WIDTH = 96.dp
private val RAIL_TWO_FIGURES_WIDTH = 68.dp
private val RAIL_ONE_FIGURE_WIDTH = 36.dp
private const val EXPAND_FADE_IN_MS = 150
private const val EXPAND_FADE_OUT_MS = 90
private const val EXPAND_SIZE_MS = 190

@Composable
internal fun LimitsAccountItem(
    entry: CompactLimitEntry,
    windows: List<LimitWindowDisplay>,
    railWindows: List<LimitWindowDisplay>,
    twoRulers: Boolean,
    expanded: Boolean,
    state: LimitsState,
    nowMs: Long,
    armedResetKey: String?,
    onToggleExpand: () -> Unit,
    onArmReset: (String?) -> Unit,
    onConfirmReset: (HostAccountUsage, ResetKind) -> Unit,
) {
    val reduced = SikemuxTheme.reducedMotion

    AnimatedContent(
        targetState = expanded,
        transitionSpec = {
            if (reduced) {
                EnterTransition.None togetherWith ExitTransition.None using SizeTransform(clip = false)
            } else {
                fadeIn(tween(EXPAND_FADE_IN_MS)) togetherWith fadeOut(tween(EXPAND_FADE_OUT_MS)) using
                    SizeTransform(clip = false) { _, _ -> tween(EXPAND_SIZE_MS) }
            }
        },
        label = "limitsAccountExpand",
        modifier = Modifier.fillMaxWidth(),
    ) { isExpanded ->
        if (isExpanded) {
            ExpandedAccountCard(
                entry = entry,
                windows = windows,
                state = state,
                nowMs = nowMs,
                armedResetKey = armedResetKey,
                onCollapse = onToggleExpand,
                onArmReset = onArmReset,
                onConfirmReset = onConfirmReset,
            )
        } else {
            CompactLimitRow(
                entry = entry,
                railWindows = railWindows,
                twoRulers = twoRulers,
                onExpand = onToggleExpand,
            )
        }
    }
}

@Composable
private fun CompactLimitRow(
    entry: CompactLimitEntry,
    railWindows: List<LimitWindowDisplay>,
    twoRulers: Boolean,
    onExpand: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val haptics = LocalHaptics.current
    val account = entry.item.account
    val displayName =
        remember(account.label, entry.provider, entry.indexInProvider, entry.totalInProvider) {
            safeAccountName(account.label, entry.provider, entry.indexInProvider, entry.totalInProvider)
        }
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    val shape = RoundedCornerShape(SikemuxRadius.control)
    val figuresWidth = if (twoRulers) RAIL_TWO_FIGURES_WIDTH else RAIL_ONE_FIGURE_WIDTH
    val primary = railWindows.getOrNull(0)
    val secondary = railWindows.getOrNull(1)

    Row(
        horizontalArrangement = Arrangement.spacedBy(10.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .fillMaxWidth()
                .height(RAIL_ROW_HEIGHT)
                .clip(shape)
                .background(if (pressed) palette.active else Color.Transparent)
                .clickable(
                    role = Role.Button,
                    interactionSource = interaction,
                    indication = null,
                    onClick = {
                        haptics.select()
                        onExpand()
                    },
                )
                .semantics { contentDescription = "Expand $displayName limits" }
                .padding(horizontal = 8.dp),
    ) {
        AccountFace(
            seed = accountMarbleSeed(account),
            place = entry.indexInProvider,
            provider = entry.provider,
            ringColor = if (pressed) palette.raised else palette.overlay,
        )

        Column(
            verticalArrangement = Arrangement.Center,
            modifier = Modifier.width(RAIL_NAME_WIDTH),
        ) {
            Text(
                text = displayName,
                style = typography.ui(13.5f, FontWeight.Medium),
                color = palette.ink,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            if (account.next == true) {
                Text(
                    text = "Next",
                    style = typography.ui(10.5f, FontWeight.SemiBold),
                    color = palette.accent,
                    maxLines = 1,
                )
            }
        }

        CompactRulersSlot(
            signedIn = account.signedIn,
            primary = primary,
            secondary = secondary,
            modifier = Modifier.weight(1f),
        )

        CompactFiguresSlot(
            signedIn = account.signedIn,
            primary = primary,
            secondary = secondary,
            width = figuresWidth,
        )

        BrandMark(
            vector = PhoneIcons.Chevron,
            size = 12.dp,
            tint = palette.inkFaint,
        )
    }
}

@Composable
private fun CompactRulersSlot(
    signedIn: Boolean,
    primary: LimitWindowDisplay?,
    secondary: LimitWindowDisplay?,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    when {
        !signedIn ->
            Text(
                text = "Signed out",
                style = typography.ui(12f),
                color = palette.tertiary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = modifier,
            )
        primary != null ->
            Column(
                verticalArrangement = Arrangement.spacedBy(3.dp),
                modifier = modifier,
            ) {
                LimitTickRuler(
                    fraction = primary.fraction,
                    signal = primary.signal,
                    height = 8.dp,
                    modifier = Modifier.fillMaxWidth(),
                )
                if (secondary != null) {
                    LimitTickRuler(
                        fraction = secondary.fraction,
                        signal = secondary.signal,
                        height = 3.dp,
                        modifier = Modifier.fillMaxWidth(),
                    )
                }
            }
        else ->
            LimitTickRuler(
                fraction = 0f,
                signal = LimitSignal.Calm,
                height = 8.dp,
                modifier = modifier,
            )
    }
}

@Composable
private fun CompactFiguresSlot(
    signedIn: Boolean,
    primary: LimitWindowDisplay?,
    secondary: LimitWindowDisplay?,
    width: Dp,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    when {
        !signedIn -> Box(modifier = Modifier.width(width))
        primary != null ->
            Row(
                horizontalArrangement = Arrangement.spacedBy(6.dp, Alignment.End),
                verticalAlignment = Alignment.Bottom,
                modifier = Modifier.width(width),
            ) {
                Text(
                    text = "${primary.roundedPercent}%",
                    style = typography.ui(12.5f, FontWeight.Medium).copy(fontFeatureSettings = "tnum"),
                    color = railPercentColor(primary.signal, palette, primary = true),
                    maxLines = 1,
                )
                if (secondary != null) {
                    Text(
                        text = "${secondary.roundedPercent}%",
                        style = typography.ui(11.5f).copy(fontFeatureSettings = "tnum"),
                        color = railPercentColor(secondary.signal, palette, primary = false),
                        maxLines = 1,
                    )
                }
            }
        else ->
            Text(
                text = "–",
                style = typography.ui(12f),
                color = palette.tertiary,
                textAlign = TextAlign.End,
                maxLines = 1,
                modifier = Modifier.width(width),
            )
    }
}

private fun railPercentColor(
    signal: LimitSignal,
    palette: SikemuxPalette,
    primary: Boolean,
): Color =
    when (signal) {
        LimitSignal.Danger -> palette.danger
        LimitSignal.Warn -> palette.warn
        LimitSignal.Calm -> if (primary) palette.ink else palette.tertiary
    }
