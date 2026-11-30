package com.nodelike.sikemux.design

import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import kotlin.math.PI
import kotlin.math.cos

private const val TWINKLE_PERIOD_MS = 1280
private val TWINKLE_PHASES = floatArrayOf(0f, 0.35f, 0.68f, 0.2f, 0.52f, 0.84f, 0.42f, 0.76f, 0.12f)

@Composable
fun WorkingSquares(modifier: Modifier = Modifier) {
    val palette = SikemuxTheme.palette
    val animate = LocalAnimationsActive.current && !SikemuxTheme.reducedMotion
    val phaseState =
        if (animate) {
            val transition = rememberInfiniteTransition(label = "workingSquares")
            transition.animateFloat(
                initialValue = 0f,
                targetValue = 1f,
                animationSpec =
                    infiniteRepeatable(
                        animation = tween(durationMillis = TWINKLE_PERIOD_MS, easing = LinearEasing),
                        repeatMode = RepeatMode.Restart,
                    ),
                label = "workingPhase",
            )
        } else {
            null
        }

    Canvas(
        modifier =
            modifier
                .size(14.dp)
                .semantics { contentDescription = "Working" },
    ) {
        val phase = phaseState?.value
        val gap = 1.5.dp.toPx()
        val cell = (size.width - gap * 2f) / 3f
        val radius = 0.75.dp.toPx()
        val corner = CornerRadius(radius, radius)
        val cellSize = Size(cell, cell)
        val liveColor = palette.live
        for (index in 0 until 9) {
            val col = index % 3
            val row = index / 3
            val cellAlpha =
                if (phase == null) {
                    0.65f
                } else {
                    (0.6 + 0.4 * cos(2.0 * PI * (phase - TWINKLE_PHASES[index]))).toFloat().coerceIn(0.2f, 1f)
                }
            drawRoundRect(
                color = liveColor.copy(alpha = cellAlpha),
                topLeft = Offset(col * (cell + gap), row * (cell + gap)),
                size = cellSize,
                cornerRadius = corner,
            )
        }
    }
}
