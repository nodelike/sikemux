package com.nodelike.sikemux.voice

import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.design.LocalAnimationsActive
import com.nodelike.sikemux.design.SikemuxTheme
import kotlin.math.PI
import kotlin.math.cos
import kotlin.math.sin

/**
 * Cymatics Chladni nodal orb matching the approved Unified Voice UX mockup.
 * Runs at 0 Hz when idle, muted, offscreen, or when reduced motion is enabled.
 */
@Composable
fun CymaticsOrb(
    phase: VoiceCallPhase,
    rmsLevel: Float,
    modifier: Modifier = Modifier,
    size: Dp = 180.dp,
    onTap: (() -> Unit)? = null,
) {
    val palette = SikemuxTheme.palette
    val animationsActive = LocalAnimationsActive.current
    val reducedMotion = SikemuxTheme.reducedMotion
    val shouldAnimate =
        animationsActive &&
            !reducedMotion &&
            phase != VoiceCallPhase.IDLE &&
            phase != VoiceCallPhase.MUTED

    val phaseRadians =
        if (shouldAnimate) {
            val transition = rememberInfiniteTransition(label = "cymaticsOrb")
            val animated by transition.animateFloat(
                initialValue = 0f,
                targetValue = (2.0 * PI).toFloat(),
                animationSpec =
                    infiniteRepeatable(
                        animation = tween(durationMillis = ORB_CYCLE_MS, easing = LinearEasing),
                        repeatMode = RepeatMode.Restart,
                    ),
                label = "orbPhase",
            )
            animated
        } else {
            0f
        }

    val coreColor = orbColorFor(phase, palette)
    val energy = orbEnergyFor(phase, rmsLevel)

    val clickMod =
        if (onTap != null) {
            Modifier.clip(CircleShape).clickable(role = Role.Button, onClick = onTap)
        } else {
            Modifier
        }

    Box(
        contentAlignment = Alignment.Center,
        modifier =
            modifier
                .size(size)
                .then(clickMod)
                .semantics { contentDescription = "Voice orb, ${phase.name.lowercase()}" },
    ) {
        Canvas(modifier = Modifier.size(size)) {
            val radius = this.size.minDimension / 2f
            val center = Offset(this.size.width / 2f, this.size.height / 2f)

            drawCircle(
                brush =
                    Brush.radialGradient(
                        colors =
                            listOf(
                                coreColor.copy(alpha = 0.24f + energy * 0.16f),
                                coreColor.copy(alpha = 0.07f),
                                Color.Transparent,
                            ),
                        center = center,
                        radius = radius,
                    ),
                radius = radius,
                center = center,
            )

            for (ring in 0 until RING_COUNT) {
                val baseR = radius * (0.34f + ring * 0.15f)
                val lobes = 3 + ring * 2
                val wobble = radius * (0.04f + energy * 0.09f) * (1f - ring * 0.16f)
                val path = Path()
                for (step in 0..CURVE_STEPS) {
                    val theta = (step.toFloat() / CURVE_STEPS) * (2.0 * PI).toFloat()
                    val nodal =
                        sin(lobes * theta + phaseRadians * (if (ring % 2 == 0) 1f else -1.3f)) *
                            cos((lobes - 1) * theta - phaseRadians * 0.7f)
                    val r = baseR + nodal * wobble
                    val x = center.x + cos(theta) * r
                    val y = center.y + sin(theta) * r
                    if (step == 0) path.moveTo(x, y) else path.lineTo(x, y)
                }
                path.close()
                drawPath(
                    path = path,
                    color = coreColor.copy(alpha = 0.78f - ring * 0.18f),
                    style = Stroke(width = (2.2f - ring * 0.4f).dp.toPx()),
                )
            }

            drawCircle(
                color = coreColor.copy(alpha = 0.88f),
                radius = radius * (0.12f + energy * 0.06f),
                center = center,
            )
        }
    }
}

@Composable
fun VoiceWaveformBars(
    levels: List<Float>,
    modifier: Modifier = Modifier,
    barColor: Color = SikemuxTheme.palette.accent,
) {
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(2.5.dp),
        modifier = modifier.height(22.dp),
    ) {
        val display = if (levels.isEmpty()) List(DEFAULT_BARS) { 0.18f } else levels
        display.forEach { level ->
            val clamped = level.coerceIn(0.12f, 1f)
            Box(
                modifier =
                    Modifier
                        .width(2.5.dp)
                        .height((4f + clamped * 18f).dp)
                        .clip(RoundedCornerShape(2.dp))
                        .background(barColor.copy(alpha = 0.45f + clamped * 0.55f)),
            )
        }
    }
}

@Composable
fun VoiceLiveBadge(modifier: Modifier = Modifier) {
    val palette = SikemuxTheme.palette
    val shape = RoundedCornerShape(999.dp)
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(4.dp),
        modifier =
            modifier
                .clip(shape)
                .background(palette.accent.copy(alpha = 0.14f))
                .border(1.dp, palette.accent.copy(alpha = 0.35f), shape)
                .padding(horizontal = 6.dp, vertical = 2.dp),
    ) {
        Box(
            modifier =
                Modifier
                    .size(5.dp)
                    .clip(CircleShape)
                    .background(palette.accent),
        )
        Text(
            text = "Live",
            style = SikemuxTheme.typography.mono(10f),
            color = palette.accent,
        )
    }
}

private fun orbColorFor(
    phase: VoiceCallPhase,
    palette: com.nodelike.sikemux.design.SikemuxPalette,
): Color =
    when (phase) {
        VoiceCallPhase.SPEAKING -> palette.accent
        VoiceCallPhase.THINKING -> palette.live
        VoiceCallPhase.BARGE_IN -> palette.warn
        VoiceCallPhase.MUTED -> palette.tertiary
        VoiceCallPhase.LISTENING, VoiceCallPhase.CONNECTING, VoiceCallPhase.IDLE -> palette.accent
    }

private fun orbEnergyFor(
    phase: VoiceCallPhase,
    rmsLevel: Float,
): Float =
    when (phase) {
        VoiceCallPhase.MUTED, VoiceCallPhase.IDLE -> 0.08f
        VoiceCallPhase.SPEAKING -> maxOf(0.55f, rmsLevel)
        VoiceCallPhase.THINKING -> 0.36f
        VoiceCallPhase.BARGE_IN -> 0.72f
        VoiceCallPhase.LISTENING, VoiceCallPhase.CONNECTING -> maxOf(0.22f, rmsLevel)
    }

private const val ORB_CYCLE_MS = 6_400
private const val RING_COUNT = 3
private const val CURVE_STEPS = 72
private const val DEFAULT_BARS = 16
