package com.nodelike.sikemux.design

import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp

private val SWITCH_TRACK_WIDTH = 42.dp
private val SWITCH_TRACK_HEIGHT = 24.dp
private val SWITCH_THUMB_SIZE = 18.dp
private val SWITCH_THUMB_INSET = 3.dp
private val SWITCH_THUMB_TRAVEL = SWITCH_TRACK_WIDTH - SWITCH_THUMB_SIZE - (SWITCH_THUMB_INSET * 2)

@Composable
fun SikemuxSwitch(
    checked: Boolean,
    onCheckedChange: (Boolean) -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
) {
    val palette = SikemuxTheme.palette
    val reduced = SikemuxTheme.reducedMotion
    val interaction = remember { MutableInteractionSource() }

    val trackColor by animateColorAsState(
        targetValue = if (checked) palette.accent else palette.sunken,
        animationSpec = SikemuxMotion.snappy(reduced),
        label = "switchTrack",
    )
    val borderColor by animateColorAsState(
        targetValue = if (checked) palette.accent else palette.borderStrong,
        animationSpec = SikemuxMotion.snappy(reduced),
        label = "switchBorder",
    )
    val onThumb = if (palette.isLight) palette.ground else palette.ink
    val thumbColor by animateColorAsState(
        targetValue = if (checked) onThumb else palette.tertiary,
        animationSpec = SikemuxMotion.snappy(reduced),
        label = "switchThumb",
    )
    val thumbOffset by animateDpAsState(
        targetValue = if (checked) SWITCH_THUMB_INSET + SWITCH_THUMB_TRAVEL else SWITCH_THUMB_INSET,
        animationSpec = SikemuxMotion.snappy(reduced),
        label = "switchOffset",
    )

    Box(
        contentAlignment = Alignment.Center,
        modifier =
            modifier
                .defaultMinSize(minWidth = 44.dp, minHeight = 36.dp)
                .toggleable(
                    value = checked,
                    enabled = enabled,
                    role = Role.Switch,
                    interactionSource = interaction,
                    indication = null,
                    onValueChange = onCheckedChange,
                )
                .alpha(if (enabled) 1f else 0.45f),
    ) {
        Box(
            modifier =
                Modifier
                    .size(width = SWITCH_TRACK_WIDTH, height = SWITCH_TRACK_HEIGHT)
                    .clip(CircleShape)
                    .background(trackColor)
                    .border(1.dp, borderColor, CircleShape),
            contentAlignment = Alignment.CenterStart,
        ) {
            Box(
                modifier =
                    Modifier
                        .offset(x = thumbOffset)
                        .size(SWITCH_THUMB_SIZE)
                        .clip(CircleShape)
                        .background(thumbColor),
            )
        }
    }
}
