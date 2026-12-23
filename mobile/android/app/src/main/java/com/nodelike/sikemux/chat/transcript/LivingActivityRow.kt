package com.nodelike.sikemux.chat.transcript

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.LocalAnimationsActive
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.ShimmerText
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics
import kotlin.math.PI
import kotlin.math.cos

private const val MATRIX_PERIOD_MS = 1280
private val MATRIX_PHASES = floatArrayOf(0f, 0.35f, 0.68f, 0.2f, 0.52f, 0.84f, 0.42f, 0.76f, 0.12f)
private val HALO_SHAPE = RoundedCornerShape(6.dp)

@Composable
internal fun LivingMatrixBadge(modifier: Modifier = Modifier) {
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

    Box(
        contentAlignment = Alignment.Center,
        modifier =
            modifier
                .size(22.dp)
                .clip(HALO_SHAPE)
                .background(palette.accent.copy(alpha = 0.11f))
                .border(1.dp, palette.accent.copy(alpha = 0.24f), HALO_SHAPE)
                .semantics { contentDescription = "Working" },
    ) {
        Canvas(modifier = Modifier.size(12.dp)) {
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
}

@Composable
internal fun LivingActivityRow(
    doing: DoingLine,
    sinceMs: Long,
    modifier: Modifier = Modifier,
    thoughtPeek: String? = null,
    expandable: Boolean = false,
    expanded: Boolean = false,
    onToggleExpand: (() -> Unit)? = null,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val clickableMod =
        if (expandable && onToggleExpand != null) {
            Modifier.clickable(role = Role.Button) {
                Haptics.treeFold(!expanded)
                onToggleExpand()
            }
        } else {
            Modifier
        }

    Column(
        verticalArrangement = Arrangement.spacedBy(3.dp),
        modifier = modifier.fillMaxWidth().padding(top = 14.dp, bottom = 6.dp).then(clickableMod),
    ) {
        Row(
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier.fillMaxWidth(),
        ) {
            LivingMatrixBadge()
            ShimmerText(
                text = doing.verb,
                style = typography.ui(13f, FontWeight.Medium),
                baseColor = palette.inkDim,
                highlightColor = palette.ink,
            )
            doing.what?.let { what ->
                Text(
                    text = what,
                    style = if (doing.typed) typography.mono(12f) else typography.ui(12.5f),
                    color = palette.secondary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f, fill = false),
                )
            }
            Text(text = "·", style = typography.mono(11f), color = palette.inkFaint)
            LiveElapsedSeconds(sinceMs = sinceMs, color = palette.inkFaint)
            if (expandable && onToggleExpand != null) {
                BrandMark(
                    vector = PhoneIcons.Chevron,
                    size = 10.dp,
                    tint = palette.inkDim,
                    modifier = Modifier.rotate(if (expanded) 90f else 0f),
                )
            }
        }
        AnimatedVisibility(
            visible = !thoughtPeek.isNullOrBlank() && !expanded,
            enter = fadeIn(tween(180)),
            exit = fadeOut(tween(140)),
        ) {
            thoughtPeek?.let { snippet ->
                Text(
                    text = snippet,
                    style = typography.ui(12f),
                    color = palette.inkFaint,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.padding(start = 30.dp),
                )
            }
        }
    }
}
