package com.nodelike.sikemux.terminals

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
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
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
import com.nodelike.sikemux.design.WorkingSquares
import java.util.Locale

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
                        WorkingSquares()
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
