package com.nodelike.sikemux.chat.transcript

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
import com.nodelike.sikemux.design.LocalAnimationsActive
import com.nodelike.sikemux.design.SikemuxTheme
import kotlin.math.PI
import kotlin.math.cos

private const val MATRIX_PERIOD_MS = 1280
private val MATRIX_PHASES = floatArrayOf(0f, 0.35f, 0.68f, 0.2f, 0.52f, 0.84f, 0.42f, 0.76f, 0.12f)

@Composable
internal fun LivingMatrix(modifier: Modifier = Modifier) {
    val palette = SikemuxTheme.palette
    val animate = LocalAnimationsActive.current && !SikemuxTheme.reducedMotion
    val phaseState =
        if (animate) {
            val transition = rememberInfiniteTransition(label = "livingMatrix")
            transition.animateFloat(
                initialValue = 0f,
                targetValue = 1f,
                animationSpec =
                    infiniteRepeatable(
                        animation = tween(durationMillis = MATRIX_PERIOD_MS, easing = LinearEasing),
                        repeatMode = RepeatMode.Restart,
                    ),
                label = "livingMatrixPhase",
            )
        } else {
            null
        }

    Canvas(modifier = modifier.size(12.dp).semantics { contentDescription = "Working" }) {
        val phase = phaseState?.value
        val gap = 1.5.dp.toPx()
        val cell = (size.width - gap * 2f) / 3f
        val corner = CornerRadius(0.75.dp.toPx(), 0.75.dp.toPx())
        val cellSize = Size(cell, cell)
        for (index in 0 until 9) {
            val col = index % 3
            val row = index / 3
            val cellAlpha =
                if (phase == null) {
                    0.72f
                } else {
                    (0.6 + 0.4 * cos(2.0 * PI * (phase - MATRIX_PHASES[index]))).toFloat().coerceIn(0.22f, 1f)
                }
            drawRoundRect(
                color = palette.accent.copy(alpha = cellAlpha),
                topLeft = Offset(col * (cell + gap), row * (cell + gap)),
                size = cellSize,
                cornerRadius = corner,
            )
        }
    }
}
