package com.nodelike.sikemux.design

import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import kotlin.math.max

@Composable
fun ShimmerText(
    text: String,
    modifier: Modifier = Modifier,
    style: TextStyle = SikemuxTheme.typography.meta,
    baseColor: Color = SikemuxTheme.palette.inkDim,
    highlightColor: Color = SikemuxTheme.palette.ink,
    maxLines: Int = 1,
) {
    val animate = LocalAnimationsActive.current && !SikemuxTheme.reducedMotion
    if (!animate) {
        Text(
            text = text,
            style = style,
            color = baseColor,
            maxLines = maxLines,
            overflow = TextOverflow.Ellipsis,
            modifier = modifier,
        )
        return
    }

    var widthPx by remember { mutableFloatStateOf(0f) }
    val colors = remember(baseColor, highlightColor) { listOf(baseColor, highlightColor, baseColor) }
    val transition = rememberInfiniteTransition(label = "shimmerText")
    val progress by transition.animateFloat(
        initialValue = 0f,
        targetValue = 1f,
        animationSpec =
            infiniteRepeatable(
                animation = tween(durationMillis = SikemuxMotion.SHIMMER_SWEEP_MS, easing = LinearEasing),
                repeatMode = RepeatMode.Restart,
            ),
        label = "shimmerProgress",
    )

    val band = max(96f, widthPx * 0.5f)
    val startX = -band + (widthPx + band * 2f) * progress
    val brush =
        Brush.linearGradient(
            colors = colors,
            start = Offset(startX - band * 0.5f, 0f),
            end = Offset(startX + band * 0.5f, 0f),
        )

    Text(
        text = text,
        style = style.copy(brush = brush),
        maxLines = maxLines,
        overflow = TextOverflow.Ellipsis,
        modifier = modifier.onSizeChanged { widthPx = it.width.toFloat() },
    )
}

@Composable
fun ShimmerBlock(
    modifier: Modifier = Modifier,
    cornerRadius: Dp = SikemuxRadius.control,
) {
    val palette = SikemuxTheme.palette
    val animate = LocalAnimationsActive.current && !SikemuxTheme.reducedMotion
    val shape = remember(cornerRadius) { RoundedCornerShape(cornerRadius) }

    if (!animate) {
        Box(modifier = modifier.clip(shape).background(palette.raised))
        return
    }

    val colors = remember(palette.raised, palette.overlay) { listOf(palette.raised, palette.overlay, palette.raised) }
    val transition = rememberInfiniteTransition(label = "shimmerBlock")
    val progressState =
        transition.animateFloat(
            initialValue = 0f,
            targetValue = 1f,
            animationSpec =
                infiniteRepeatable(
                    animation = tween(durationMillis = SikemuxMotion.SHIMMER_SWEEP_MS, easing = LinearEasing),
                    repeatMode = RepeatMode.Restart,
                ),
            label = "shimmerBlockProgress",
        )

    Box(
        modifier =
            modifier
                .clip(shape)
                .drawBehind {
                    val band = max(120f, size.width * 0.45f)
                    val startX = -band + (size.width + band * 2f) * progressState.value
                    drawRect(
                        brush =
                            Brush.linearGradient(
                                colors = colors,
                                start = Offset(startX - band * 0.5f, 0f),
                                end = Offset(startX + band * 0.5f, 0f),
                            ),
                    )
                },
    )
}
