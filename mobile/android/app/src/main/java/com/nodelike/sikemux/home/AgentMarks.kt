package com.nodelike.sikemux.home

import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.TurnPhase
import com.nodelike.sikemux.core.TurnState
import com.nodelike.sikemux.core.TurnWait
import com.nodelike.sikemux.core.TurnWaitKind
import com.nodelike.sikemux.core.formatAgeShort
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxTheme
import kotlin.math.PI
import kotlin.math.ceil
import kotlin.math.cos
import kotlin.math.max
import kotlin.math.min

private const val TWINKLE_PERIOD_MS = 1280
private const val MINUTE_MS = 60_000L
private val TWINKLE_PHASES = floatArrayOf(0f, 0.35f, 0.68f, 0.2f, 0.52f, 0.84f, 0.42f, 0.76f, 0.12f)

@Composable
fun WorkingSquares(modifier: Modifier = Modifier) {
    val palette = SikemuxTheme.palette
    val reduced = SikemuxTheme.reducedMotion
    val phase =
        if (reduced) {
            0f
        } else {
            val transition = rememberInfiniteTransition(label = "workingSquares")
            val animated by transition.animateFloat(
                initialValue = 0f,
                targetValue = 1f,
                animationSpec =
                    infiniteRepeatable(
                        animation = tween(durationMillis = TWINKLE_PERIOD_MS, easing = LinearEasing),
                        repeatMode = RepeatMode.Restart,
                    ),
                label = "workingPhase",
            )
            animated
        }

    Canvas(
        modifier =
            modifier
                .size(14.dp)
                .semantics { contentDescription = "Working" },
    ) {
        val gap = 1.5.dp.toPx()
        val cell = (size.width - gap * 2f) / 3f
        val radius = 0.75.dp.toPx()
        for (index in 0 until 9) {
            val col = index % 3
            val row = index / 3
            val cellAlpha =
                if (reduced) {
                    0.65f
                } else {
                    (0.6 + 0.4 * cos(2.0 * PI * (phase - TWINKLE_PHASES[index]))).toFloat().coerceIn(0.2f, 1f)
                }
            drawRoundRect(
                color = palette.live.copy(alpha = cellAlpha),
                topLeft = Offset(col * (cell + gap), row * (cell + gap)),
                size = Size(cell, cell),
                cornerRadius = CornerRadius(radius, radius),
            )
        }
    }
}

@Composable
fun StatusDot(
    color: Color,
    modifier: Modifier = Modifier,
    size: Dp = 7.dp,
    hollow: Boolean = false,
) {
    val shape = CircleShape
    Box(
        modifier =
            modifier
                .size(size)
                .clip(shape)
                .then(if (hollow) Modifier.border(1.5.dp, color, shape) else Modifier.background(color)),
    )
}

@Composable
fun NeedsYouDot(modifier: Modifier = Modifier) {
    val palette = SikemuxTheme.palette
    val reduced = SikemuxTheme.reducedMotion
    val pulse =
        if (reduced) {
            0f
        } else {
            val transition = rememberInfiniteTransition(label = "needsYouPing")
            val animated by transition.animateFloat(
                initialValue = 0f,
                targetValue = 1f,
                animationSpec =
                    infiniteRepeatable(
                        animation = tween(durationMillis = 1600, easing = LinearEasing),
                        repeatMode = RepeatMode.Restart,
                    ),
                label = "needsYouPhase",
            )
            animated
        }

    Box(
        contentAlignment = Alignment.Center,
        modifier =
            modifier
                .size(16.dp)
                .semantics { contentDescription = "Needs input" },
    ) {
        if (!reduced) {
            Canvas(modifier = Modifier.size(16.dp)) {
                val baseRadius = 3.5.dp.toPx()
                val ringRadius = baseRadius * (0.8f + 1.4f * pulse)
                val ringAlpha = (1f - pulse).coerceIn(0f, 1f) * 0.7f
                drawCircle(
                    color = palette.warn.copy(alpha = ringAlpha),
                    radius = ringRadius,
                    style = Stroke(width = 1.dp.toPx()),
                )
            }
        }
        StatusDot(color = palette.warn, size = 7.dp)
    }
}

@Composable
fun WaitRing(
    share: Float,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    Canvas(modifier = modifier.size(11.dp)) {
        val stroke = 1.6.dp.toPx()
        val inset = stroke / 2f
        val arcSize = Size(size.width - stroke, size.height - stroke)
        drawArc(
            color = palette.border,
            startAngle = 0f,
            sweepAngle = 360f,
            useCenter = false,
            topLeft = Offset(inset, inset),
            size = arcSize,
            style = Stroke(width = stroke),
        )
        drawArc(
            color = palette.secondary,
            startAngle = -90f,
            sweepAngle = 360f * share.coerceIn(0f, 1f),
            useCenter = false,
            topLeft = Offset(inset, inset),
            size = arcSize,
            style = Stroke(width = stroke, cap = StrokeCap.Round),
        )
    }
}

@Composable
fun TurnMark(
    turn: TurnState?,
    nowMs: Long,
    modifier: Modifier = Modifier,
) {
    if (turn == null || turn.seen == true) return
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val share = if (turn.state == TurnPhase.WAITING) ringShare(turn.wait, nowMs) else null
    val time = rowMinutes(turn, nowMs)
    val tint =
        when {
            turn.state == TurnPhase.NEEDS_YOU -> palette.warn
            turn.state == TurnPhase.WAITING && share == null -> palette.cmd
            else -> palette.tertiary
        }

    Row(
        horizontalArrangement = Arrangement.spacedBy(3.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier = modifier,
    ) {
        if (time != null) {
            Text(
                text = time,
                style = typography.ui(11f).copy(fontFeatureSettings = "tnum"),
                color = tint,
                maxLines = 1,
            )
        }
        Box(contentAlignment = Alignment.Center, modifier = Modifier.size(16.dp)) {
            when (turn.state) {
                TurnPhase.WORKING -> WorkingSquares()
                TurnPhase.WAITING ->
                    if (share != null) {
                        WaitRing(share = share)
                    } else {
                        BrandMark(vector = PhoneIcons.Timer, size = 11.dp, tint = palette.cmd)
                    }
                TurnPhase.NEEDS_YOU -> StatusDot(color = palette.warn, size = 7.dp)
                TurnPhase.DONE -> StatusDot(color = palette.accent, size = 7.dp)
                TurnPhase.FAILED -> StatusDot(color = palette.danger, size = 7.dp)
                TurnPhase.STOPPED -> StatusDot(color = palette.secondary, size = 7.dp, hollow = true)
                TurnPhase.UNKNOWN -> Unit
            }
        }
    }
}

private fun ringShare(
    wait: TurnWait?,
    nowMs: Long,
): Float? {
    val expected = wait?.expectedMs?.takeIf { it > 0L } ?: return null
    if (wait.kind != TurnWaitKind.CI && wait.kind != TurnWaitKind.CHECK) return null
    return min(1f, max(0f, (nowMs - wait.startedAt).toFloat() / expected.toFloat()))
}

private fun rowMinutes(
    turn: TurnState,
    nowMs: Long,
): String? =
    when (turn.state) {
        TurnPhase.NEEDS_YOU -> turn.call?.let { formatAgeShort(it.waitingSince, nowMs) }
        TurnPhase.WAITING -> {
            val wait = turn.wait
            when {
                wait == null -> null
                ringShare(wait, nowMs) != null && wait.expectedMs != null -> {
                    val left = max(1L, ceil((wait.startedAt + wait.expectedMs - nowMs).toDouble() / MINUTE_MS).toLong())
                    "${left}m"
                }
                wait.until != null -> formatCountdown(wait.until - nowMs)
                else -> null
            }
        }
        else -> null
    }

private fun formatCountdown(remainingMs: Long): String {
    if (remainingMs <= 0L) return "now"
    val minutes = ceil(remainingMs.toDouble() / MINUTE_MS).toLong()
    return when {
        minutes < 60L -> "${minutes}m"
        minutes < 24L * 60L -> "${minutes / 60L}h"
        else -> "${minutes / (24L * 60L)}d"
    }
}
