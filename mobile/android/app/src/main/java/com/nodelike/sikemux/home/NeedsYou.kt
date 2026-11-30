package com.nodelike.sikemux.home

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxMotion
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics

@Immutable
data class OffscreenNeedsYou(
    val aboveIndices: List<Int> = emptyList(),
    val belowIndices: List<Int> = emptyList(),
) {
    val aboveCount: Int get() = aboveIndices.size
    val belowCount: Int get() = belowIndices.size
    val nearestAbove: Int? get() = aboveIndices.lastOrNull()
    val nearestBelow: Int? get() = belowIndices.firstOrNull()
}

@Composable
fun rememberOffscreenNeedsYou(
    listState: LazyListState,
    needingRowIndices: List<Int>,
): OffscreenNeedsYou {
    val offscreen by remember(listState, needingRowIndices) {
        derivedStateOf {
            if (needingRowIndices.isEmpty()) return@derivedStateOf OffscreenNeedsYou()
            val visible = listState.layoutInfo.visibleItemsInfo
            if (visible.isEmpty()) return@derivedStateOf OffscreenNeedsYou()
            val firstVisible = visible.first().index
            val lastVisible = visible.last().index
            val above = needingRowIndices.filter { it < firstVisible }
            val below = needingRowIndices.filter { it > lastVisible }
            OffscreenNeedsYou(aboveIndices = above, belowIndices = below)
        }
    }
    return offscreen
}

@Composable
fun NeedsYouChip(
    count: Int,
    up: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val reduced = SikemuxTheme.reducedMotion
    val haptics = LocalHaptics.current
    val shape = RoundedCornerShape(12.dp)

    AnimatedVisibility(
        visible = count > 0,
        enter = fadeIn(SikemuxMotion.snappy(reduced)) + scaleIn(SikemuxMotion.snappy(reduced), initialScale = 0.92f),
        exit = fadeOut(SikemuxMotion.snappy(reduced)) + scaleOut(SikemuxMotion.snappy(reduced), targetScale = 0.92f),
        modifier = modifier,
    ) {
        Box(
            modifier =
                Modifier
                    .shadow(elevation = 4.dp, shape = shape, clip = false)
                    .clip(shape)
                    .background(palette.raised)
                    .clickable(
                        role = Role.Button,
                        interactionSource = remember { MutableInteractionSource() },
                        indication = null,
                        onClick = {
                            haptics.tabSwitch()
                            onClick()
                        },
                    )
                    .semantics {
                        contentDescription = if (count > 1) "Needs you, $count" else "Needs you"
                    },
        ) {
            Row(
                horizontalArrangement = Arrangement.spacedBy(4.dp),
                verticalAlignment = Alignment.CenterVertically,
                modifier =
                    Modifier
                        .height(26.dp)
                        .background(palette.warn.copy(alpha = 0.20f))
                        .padding(horizontal = 10.dp),
            ) {
                BrandMark(
                    vector = if (up) PhoneIcons.ArrowUp else PhoneIcons.ArrowDown,
                    size = 11.dp,
                    tint = palette.warn,
                )
                Text(
                    text = "Needs you",
                    style = typography.ui(12f, FontWeight.Medium),
                    color = palette.warn,
                    maxLines = 1,
                )
                if (count > 1) {
                    Text(
                        text = count.toString(),
                        style = typography.ui(12f, FontWeight.SemiBold).copy(fontFeatureSettings = "tnum"),
                        color = palette.warn,
                        maxLines = 1,
                    )
                }
            }
        }
    }
}
