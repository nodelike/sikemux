package com.nodelike.sikemux.voice

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.design.LocalAnimationsActive
import com.nodelike.sikemux.design.SikemuxTheme
import kotlinx.coroutines.delay
import kotlin.math.PI
import kotlin.math.floor
import kotlin.math.sin

/** The strip under dictated words, as wide as its room: a bar for each 55 ms, the newest on the right. */
@Composable
internal fun SpeechStrip(
    levels: List<Float>,
    listening: Boolean,
    ink: Color,
    modifier: Modifier = Modifier,
    height: Dp = STRIP_HEIGHT,
) {
    val heard = remember { HeardLevels(levels) }
    val latest by rememberUpdatedState(levels.lastOrNull() ?: 0f)
    val moves = listening && LocalAnimationsActive.current && LocalVoiceStage.current == null
    LaunchedEffect(moves) {
        while (moves) {
            delay(BAR_MS)
            heard.add(latest)
        }
    }
    Canvas(modifier.height(height)) {
        val step = (BAR_WIDE + BAR_GAP).toPx()
        val newest = heard.added - 1
        var x = size.width - BAR_WIDE.toPx() / 2
        var bar = newest
        while (x > 0f) {
            val tall = heard.at(bar).coerceIn(PAUSE_DOT, 1f)
            drawBar(x, tall, ink, alpha = 0.5f + 0.5f * smoothstep(PAUSE_DOT, 0.55f, tall))
            x -= step
            bar--
        }
    }
}

/** The mark of a live call: five upright bars, still on a button and swinging while someone talks. */
@Composable
internal fun VoiceGlyph(
    ink: Color,
    modifier: Modifier = Modifier,
    height: Dp = 16.dp,
    swinging: Boolean = false,
) {
    val moves = swinging && LocalAnimationsActive.current && !SikemuxTheme.reducedMotion
    var seconds by remember { mutableFloatStateOf(0f) }
    LaunchedEffect(moves) {
        if (!moves) return@LaunchedEffect
        val from = withFrameNanos { it }
        while (true) withFrameNanos { seconds = (it - from) / NANOS }
    }
    Canvas(modifier.size(width = (BAR_WIDE + BAR_GAP) * GLYPH_BARS - BAR_GAP, height = height)) {
        val step = (BAR_WIDE + BAR_GAP).toPx()
        for (bar in 0 until GLYPH_BARS) {
            val tall =
                if (moves) {
                    val swing = 0.5f + 0.5f * sin(seconds * (5.6f + 1.9f * roll(bar + 3)) + bar * 1.7f)
                    0.3f + 0.7f * swing
                } else {
                    0.45f + 0.55f * sin(PI.toFloat() * (bar + 0.5f) / GLYPH_BARS)
                }
            drawBar(BAR_WIDE.toPx() / 2 + step * bar, tall, ink, alpha = 1f)
        }
    }
}

private fun DrawScope.drawBar(
    x: Float,
    tall: Float,
    ink: Color,
    alpha: Float,
) {
    val wide = BAR_WIDE.toPx()
    val reach = ((size.height * tall - wide) / 2).coerceAtLeast(0.01f)
    drawLine(
        color = ink,
        start = Offset(x, center.y - reach),
        end = Offset(x, center.y + reach),
        strokeWidth = wide,
        cap = StrokeCap.Round,
        alpha = alpha,
    )
}

// The last few seconds of loudness. The microphone reports slower than bars pass, so each bar takes its
// own share of the last report rather than several standing equally tall.
private class HeardLevels(
    start: List<Float>,
) {
    private val kept = FloatArray(KEPT)
    var added by mutableIntStateOf(0)
        private set

    init {
        start.takeLast(KEPT).forEach(::add)
    }

    fun add(level: Float) {
        kept[added % KEPT] = level * (0.4f + 0.6f * roll(added))
        added++
    }

    fun at(bar: Int): Float = if (bar < 0 || bar <= added - KEPT) 0f else kept[bar % KEPT]
}

private fun roll(seed: Int): Float {
    val wave = sin(seed * 12.9898f) * 43_758.547f
    return wave - floor(wave)
}

internal fun smoothstep(
    low: Float,
    high: Float,
    at: Float,
): Float {
    val share = ((at - low) / (high - low)).coerceIn(0f, 1f)
    return share * share * (3f - 2f * share)
}

private val STRIP_HEIGHT = 24.dp
private val BAR_WIDE = 2.5.dp
private val BAR_GAP = 2.dp
private const val BAR_MS = 55L
private const val PAUSE_DOT = 0.1f
private const val GLYPH_BARS = 5
private const val KEPT = 256
private const val NANOS = 1_000_000_000f
