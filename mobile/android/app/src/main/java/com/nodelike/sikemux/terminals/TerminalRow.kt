package com.nodelike.sikemux.terminals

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
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.SessionInfo
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.ListRow
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import java.util.Locale
import kotlin.math.PI
import kotlin.math.cos

private const val TERMINAL_TWINKLE_MS = 1280
private val TERMINAL_TWINKLE_PHASES = floatArrayOf(0f, 0.35f, 0.68f, 0.2f, 0.52f, 0.84f, 0.42f, 0.76f, 0.12f)

fun terminalTitle(session: SessionInfo): String {
    val task = session.task
    if (task != null) return task.label
    if (!session.agentName.isNullOrBlank()) {
        return session.title?.takeIf { it.isNotBlank() }
            ?: terminalAgentLabel(session.agentType ?: "agent")
    }
    return session.agentType?.takeIf { it.isNotBlank() } ?: session.railName ?: "Terminal"
}

fun terminalDetail(session: SessionInfo): String {
    val task = session.task
    if (task != null) return task.command
    if (session.running) return "Running"
    val exit = session.exit
    if (!exit?.signal.isNullOrBlank()) return "stopped by ${exit?.signal}"
    return if (exit?.code != null) "exited ${exit.code}" else "exited"
}

private fun terminalAgentLabel(provider: String): String =
    when (provider.lowercase(Locale.US)) {
        "claude" -> "Claude"
        "codex" -> "Codex"
        "pi" -> "Pi"
        "opencode" -> "OpenCode"
        "omp" -> "OMP"
        "grok" -> "Grok"
        "muse" -> "Muse"
        "antigravity" -> "Antigravity"
        "hermes" -> "Hermes"
        else -> provider.replaceFirstChar { if (it.isLowerCase()) it.titlecase(Locale.US) else it.toString() }
    }

@Composable
fun TerminalRow(
    session: SessionInfo,
    modifier: Modifier = Modifier,
    hostTag: String? = null,
    stale: Boolean = false,
) {
    val palette = SikemuxTheme.palette
    ListRow(
        modifier = if (stale) modifier.alpha(0.6f) else modifier,
        dim = !session.running,
        title = terminalTitle(session),
        name = if (session.task != null) null else session.agentName,
        detail = terminalDetail(session),
        mark = {
            BrandMark(
                vector = PhoneIcons.Terminal,
                size = 15.dp,
                tint = if (session.running) palette.live else palette.tertiary,
            )
        },
        end = {
            Row(
                horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                if (hostTag != null) {
                    TerminalHostChip(name = hostTag)
                }
                if (session.running) {
                    if (session.task != null) {
                        TerminalWorkingSquares()
                    } else {
                        Box(
                            modifier =
                                Modifier
                                    .size(7.dp)
                                    .clip(CircleShape)
                                    .background(palette.live)
                                    .semantics { contentDescription = "Running" },
                        )
                    }
                }
            }
        },
    )
}

@Composable
internal fun TerminalHostChip(
    name: String,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val shape = RoundedCornerShape(SikemuxRadius.chip)
    Box(
        modifier =
            modifier
                .widthIn(max = 88.dp)
                .clip(shape)
                .background(palette.overlay)
                .border(1.dp, palette.border, shape)
                .padding(horizontal = 5.dp, vertical = 1.5.dp),
    ) {
        Text(
            text = name,
            style = typography.ui(10f, FontWeight.Medium),
            color = palette.secondary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

@Composable
private fun TerminalWorkingSquares() {
    val palette = SikemuxTheme.palette
    val reduced = SikemuxTheme.reducedMotion
    val phase =
        if (reduced) {
            0f
        } else {
            val transition = rememberInfiniteTransition(label = "terminalTaskWorking")
            val animated by transition.animateFloat(
                initialValue = 0f,
                targetValue = 1f,
                animationSpec =
                    infiniteRepeatable(
                        animation = tween(durationMillis = TERMINAL_TWINKLE_MS, easing = LinearEasing),
                        repeatMode = RepeatMode.Restart,
                    ),
                label = "terminalWorkingPhase",
            )
            animated
        }

    Canvas(
        modifier =
            Modifier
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
                    (0.6 + 0.4 * cos(2.0 * PI * (phase - TERMINAL_TWINKLE_PHASES[index]))).toFloat().coerceIn(0.2f, 1f)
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
