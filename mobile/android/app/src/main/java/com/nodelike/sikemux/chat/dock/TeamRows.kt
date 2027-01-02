package com.nodelike.sikemux.chat.dock

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.chat.transcript.AgentMarkIcon
import com.nodelike.sikemux.chat.transcript.LiveElapsedSeconds
import com.nodelike.sikemux.core.TurnPhase
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.StatusDot
import com.nodelike.sikemux.design.WorkingSquares

private const val FEW = 4
private val MORE_INDENT = 38.dp

@Composable
internal fun TeamRows(
    teammates: List<Teammate>,
    acts: DockActs,
    nowMs: Long,
    showAll: Boolean,
    onShowAll: (Boolean) -> Unit,
) {
    val shown = if (showAll) teammates else teammates.take(FEW)
    shown.forEach { TeammateRow(it, acts, nowMs) }
    if (teammates.size > FEW) {
        Box(
            contentAlignment = Alignment.CenterStart,
            modifier =
                Modifier
                    .fillMaxWidth()
                    .clickable(role = Role.Button) { onShowAll(!showAll) }
                    .heightIn(min = DOCK_ROW)
                    .padding(start = MORE_INDENT),
        ) {
            Text(
                text = if (showAll) "Show fewer" else "${teammates.size - FEW} more",
                style = SikemuxTheme.typography.ui(12.5f, FontWeight.Medium),
                color = SikemuxTheme.palette.tertiary,
            )
        }
    }
}

@Composable
private fun TeammateRow(
    teammate: Teammate,
    acts: DockActs,
    nowMs: Long,
) {
    val palette = SikemuxTheme.palette
    val opens = acts.canOpen(teammate)
    DockRow(
        mark = {
            AgentMarkIcon(
                provider = teammate.cli,
                chief = false,
                sizeDp = 15f,
                face = teammate.face,
                agentId = teammate.agentId,
                name = teammate.name,
            )
        },
        onClick = if (opens) ({ acts.onOpenTeammate(teammate) }) else null,
        onClickLabel = "Open chat",
    ) {
        DockWords(
            name = teammate.name,
            detail = teammate.detail(acts.makerOf, nowMs)?.firstLine()?.takeIf { it != teammate.name },
        )
        if (teammate.turn.state == TurnPhase.WORKING && !teammate.needsYou) {
            LiveElapsedSeconds(
                sinceMs = teammate.turn.since,
                color = palette.tertiary,
                style = SikemuxTheme.typography.ui(12f).copy(fontFeatureSettings = "tnum"),
            )
        } else {
            DockMeta(
                text = if (teammate.needsYou) needsYouWords(teammate, nowMs) else briefTurn(teammate.turn, nowMs),
                color =
                    when {
                        teammate.needsYou -> palette.warn
                        teammate.turn.state == TurnPhase.FAILED -> palette.danger
                        else -> palette.tertiary
                    },
            )
        }
        Box(contentAlignment = Alignment.Center, modifier = Modifier.size(14.dp)) { StateMark(teammate) }
        if (opens) BrandMark(vector = PhoneIcons.Chevron, size = 12.dp, tint = palette.rest)
    }
}

private fun needsYouWords(
    teammate: Teammate,
    nowMs: Long,
): String = if (teammate.turn.state == TurnPhase.NEEDS_YOU) briefTurn(teammate.turn, nowMs) else "needs you"

@Composable
private fun StateMark(teammate: Teammate) {
    val palette = SikemuxTheme.palette
    if (teammate.needsYou) {
        StatusDot(color = palette.warn, size = 7.dp)
        return
    }
    when (teammate.turn.state) {
        TurnPhase.WORKING -> WorkingSquares()
        TurnPhase.WAITING -> BrandMark(vector = PhoneIcons.Timer, size = 12.dp, tint = palette.cmd)
        TurnPhase.FAILED -> StatusDot(color = palette.danger, size = 7.dp)
        TurnPhase.STOPPED -> StatusDot(color = palette.secondary, size = 7.dp, hollow = true)
        else -> StatusDot(color = palette.accent, size = 7.dp)
    }
}
