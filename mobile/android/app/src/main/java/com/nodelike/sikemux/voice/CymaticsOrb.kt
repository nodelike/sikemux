package com.nodelike.sikemux.voice

import android.graphics.Paint
import android.graphics.PorterDuff
import android.graphics.PorterDuffXfermode
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.drawIntoCanvas
import androidx.compose.ui.graphics.drawscope.rotateRad
import androidx.compose.ui.graphics.lerp
import androidx.compose.ui.graphics.nativeCanvas
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.design.LocalAnimationsActive
import com.nodelike.sikemux.design.SikemuxPalette
import com.nodelike.sikemux.design.SikemuxTheme

/** A call's orb: fine grains of light gathering on the still lines of a sounding plate. */
@Composable
fun CymaticsOrb(
    phase: VoiceCallPhase,
    rmsLevel: Float,
    modifier: Modifier = Modifier,
    size: Dp = 310.dp,
    onTap: (() -> Unit)? = null,
) {
    val palette = SikemuxTheme.palette
    val sand = remember { OrbSand(phase) }
    val inks = remember(phase, palette) { orbInks(phase, palette) }
    val look = remember(palette.isLight) { OrbLook(palette.isLight) }
    val glow =
        remember(palette.accent) {
            Brush.radialGradient(listOf(palette.accent, palette.accent.copy(alpha = 0f)))
        }
    val level by rememberUpdatedState(rmsLevel)
    val moves = LocalAnimationsActive.current && !SikemuxTheme.reducedMotion
    var frame by remember { mutableIntStateOf(0) }
    LaunchedEffect(phase, inks, moves) {
        sand.enter(phase)
        if (!moves) {
            sand.settle(level, inks)
            frame++
            return@LaunchedEffect
        }
        var last = withFrameNanos { it }
        // Muted sand comes to rest and then costs nothing.
        while (phase != VoiceCallPhase.MUTED || sand.since < MUTED_RESTS_AFTER) {
            withFrameNanos { now ->
                sand.step(((now - last) / NANOS).coerceAtMost(0.05f), level, inks)
                last = now
                frame++
            }
        }
    }
    val tap =
        if (onTap == null) {
            Modifier
        } else {
            Modifier.clickable(
                interactionSource = remember { MutableInteractionSource() },
                indication = null,
                role = Role.Button,
                onClickLabel = "Interrupt",
                onClick = onTap,
            )
        }
    Canvas(
        modifier
            .size(size)
            .then(tap)
            .semantics { contentDescription = "Voice orb, ${phase.name.lowercase().replace('_', ' ')}" },
    ) {
        if (frame >= 0) drawOrb(sand, look, glow, palette)
    }
}

private fun DrawScope.drawOrb(
    sand: OrbSand,
    look: OrbLook,
    glow: Brush,
    palette: SikemuxPalette,
) {
    val radius = size.minDimension * 0.4f * (1f + sand.level * 0.07f)
    val lit = (if (palette.isLight) 0.05f else 0.1f) + 0.14f * sand.level
    drawCircle(brush = glow, radius = size.minDimension / 2, alpha = lit * sand.lit)
    if (sand.phase == VoiceCallPhase.BARGE_IN && sand.since < 1f) {
        drawCircle(
            color = palette.warn,
            radius = radius * (0.35f + sand.since * 1.05f),
            alpha = (1f - sand.since) * 0.5f,
            style = Stroke(1.5.dp.toPx()),
        )
    }
    rotateRad(sand.turn) {
        drawIntoCanvas { canvas ->
            look.paint.strokeWidth = GRAIN.toPx()
            for (ink in 0 until OrbSand.INKS) {
                look.paint.color = sand.inkColor(ink)
                canvas.nativeCanvas.drawPoints(sand.points(ink, center.x, center.y, radius), look.paint)
            }
        }
    }
}

// Grains add up to light on a dark screen, and lie on a light one as ink does.
private class OrbLook(
    light: Boolean,
) {
    val paint =
        Paint(Paint.ANTI_ALIAS_FLAG).apply {
            strokeCap = Paint.Cap.ROUND
            if (!light) xfermode = PorterDuffXfermode(PorterDuff.Mode.ADD)
        }
}

// The deep, tint, other and bright inks of a state's sand.
private fun orbInks(
    phase: VoiceCallPhase,
    palette: SikemuxPalette,
): FloatArray {
    val accent = palette.accent
    val deep = lerp(accent, palette.sunken, if (palette.isLight) 0.4f else 0.5f)
    val bright = if (palette.isLight) lerp(accent, palette.ink, 0.5f) else lerp(accent, Color.White, 0.8f)
    val inks =
        when (phase) {
            VoiceCallPhase.MUTED, VoiceCallPhase.IDLE ->
                listOf(palette.rest, palette.tertiary, palette.tertiary, palette.secondary)
            VoiceCallPhase.THINKING, VoiceCallPhase.CONNECTING ->
                listOf(
                    deep,
                    lerp(accent, palette.sunken, 0.25f),
                    lerp(accent, palette.secondary, 0.3f),
                    lerp(bright, accent, 0.3f),
                )
            VoiceCallPhase.SPEAKING -> listOf(deep, accent, palette.cmd, bright)
            VoiceCallPhase.BARGE_IN -> listOf(deep, accent, palette.warn, bright)
            VoiceCallPhase.LISTENING -> listOf(deep, accent, accent, bright)
        }
    return FloatArray(OrbSand.INKS * 3) { part ->
        val ink = inks[part / 3]
        when (part % 3) {
            0 -> ink.red
            1 -> ink.green
            else -> ink.blue
        }
    }
}

private val GRAIN = 1.5.dp
private const val MUTED_RESTS_AFTER = 2.5f
private const val NANOS = 1_000_000_000f
