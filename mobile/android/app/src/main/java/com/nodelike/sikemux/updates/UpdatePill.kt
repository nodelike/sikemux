package com.nodelike.sikemux.updates

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.design.SikemuxMotion
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics

@Composable
fun UpdatePill(
    state: UpdateState,
    onAction: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val visible =
        state is UpdateState.Available ||
            state is UpdateState.Downloading ||
            state is UpdateState.ReadyToInstall ||
            state is UpdateState.Error
    val reduced = SikemuxTheme.reducedMotion

    AnimatedVisibility(
        visible = visible,
        enter = fadeIn(SikemuxMotion.fluid(reduced)) + expandVertically(SikemuxMotion.fluid(reduced)),
        exit = fadeOut(SikemuxMotion.snappy(reduced)) + shrinkVertically(SikemuxMotion.snappy(reduced)),
        modifier = modifier,
    ) {
        UpdatePillBody(state = state, onAction = onAction)
    }
}

@Composable
private fun UpdatePillBody(
    state: UpdateState,
    onAction: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val reduced = SikemuxTheme.reducedMotion
    val haptics = LocalHaptics.current
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    val interactive = state !is UpdateState.Downloading
    val scale by animateFloatAsState(
        targetValue = if (pressed && interactive && !reduced) 0.97f else 1f,
        animationSpec = SikemuxMotion.tactile(reduced),
        label = "updatePillScale",
    )

    val shape = RoundedCornerShape(SikemuxRadius.control)
    val borderColor =
        when (state) {
            is UpdateState.Error -> palette.danger.copy(alpha = 0.55f)
            is UpdateState.ReadyToInstall -> palette.live.copy(alpha = 0.55f)
            else -> palette.borderSelected
        }
    val fillColor =
        when (state) {
            is UpdateState.Error -> palette.raised
            is UpdateState.ReadyToInstall -> palette.raised
            else -> palette.accentSoft
        }

    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .defaultMinSize(minHeight = 36.dp)
                .graphicsLayer {
                    scaleX = scale
                    scaleY = scale
                }
                .clip(shape)
                .background(fillColor)
                .border(1.dp, borderColor, shape)
                .clickable(
                    enabled = interactive,
                    role = Role.Button,
                    interactionSource = interaction,
                    indication = null,
                    onClick = {
                        if (state is UpdateState.ReadyToInstall) {
                            haptics.askApprove()
                        } else {
                            haptics.tabSwitch()
                        }
                        onAction()
                    },
                )
                .padding(horizontal = SikemuxSpace.s3, vertical = SikemuxSpace.s1h),
    ) {
        UpdateLeadingIndicator(state = state)
        Text(
            text = updateLabel(state),
            style = typography.chip,
            color = if (state is UpdateState.Error) palette.danger else palette.ink,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

@Composable
private fun UpdateLeadingIndicator(state: UpdateState) {
    val palette = SikemuxTheme.palette
    when (state) {
        is UpdateState.Downloading -> {
            if (state.progress > 0f) {
                CircularProgressIndicator(
                    progress = { state.progress },
                    color = palette.accent,
                    trackColor = palette.border,
                    strokeWidth = 2.dp,
                    modifier = Modifier.size(14.dp),
                )
            } else {
                CircularProgressIndicator(
                    color = palette.accent,
                    strokeWidth = 2.dp,
                    modifier = Modifier.size(14.dp),
                )
            }
        }
        is UpdateState.ReadyToInstall -> {
            Box(
                modifier =
                    Modifier
                        .size(7.dp)
                        .clip(RoundedCornerShape(4.dp))
                        .background(palette.live),
            )
        }
        is UpdateState.Error -> {
            Box(
                modifier =
                    Modifier
                        .size(7.dp)
                        .clip(RoundedCornerShape(4.dp))
                        .background(palette.danger),
            )
        }
        else -> {
            Box(
                modifier =
                    Modifier
                        .size(7.dp)
                        .clip(RoundedCornerShape(4.dp))
                        .background(palette.accent),
            )
        }
    }
}

private fun updateLabel(state: UpdateState): String =
    when (state) {
        is UpdateState.Available -> "Update ${state.version} · Tap to download"
        is UpdateState.Downloading -> {
            val pct = (state.progress * 100f).toInt().coerceIn(0, 100)
            if (pct > 0) "Downloading update · $pct%" else "Downloading update…"
        }
        is UpdateState.ReadyToInstall ->
            if (state.source == UpdateChannelSource.PlayStore) {
                "Update ready · Tap to restart"
            } else {
                "Update ready · Tap to install"
            }
        is UpdateState.Error -> "Update failed · Tap to retry"
        UpdateState.Idle, UpdateState.Checking -> ""
    }
