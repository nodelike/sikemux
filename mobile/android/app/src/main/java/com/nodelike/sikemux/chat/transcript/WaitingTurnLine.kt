package com.nodelike.sikemux.chat.transcript

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.TurnWait
import com.nodelike.sikemux.core.TurnWaitKind
import com.nodelike.sikemux.design.AgentInlinePill
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxTheme
import kotlinx.coroutines.delay
import kotlin.math.max

private const val SHOWN_AGENTS = 2
private const val MINUTE_MS = 60_000L

@Composable
internal fun WaitingTurnLine(
    wait: TurnWait,
    crew: TranscriptCrew,
    onOpenAgent: (String) -> Unit,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    var nowMs by remember(wait) { mutableLongStateOf(System.currentTimeMillis()) }
    LaunchedEffect(wait) {
        while (true) {
            delay(MINUTE_MS)
            nowMs = System.currentTimeMillis()
        }
    }
    val waitedOn = remember(wait, crew) { waitedAgents(wait, crew) }
    val parts = waitedParts(wait, nowMs)

    Row(
        horizontalArrangement = Arrangement.spacedBy(6.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier = modifier.fillMaxWidth().padding(top = 14.dp, bottom = 6.dp),
    ) {
        BrandMark(vector = PhoneIcons.Timer, size = 14.dp, tint = palette.cmd)
        if (waitedOn.isNotEmpty()) {
            Text(
                text = "Waiting on",
                style = typography.ui(13f, FontWeight.Medium),
                color = palette.cmd,
                maxLines = 1,
            )
            waitedOn.take(SHOWN_AGENTS).forEach { agent ->
                AgentInlinePill(
                    agentName = agent.written,
                    onClick = { onOpenAgent(agent.id) },
                    mark = {
                        AgentMarkIcon(
                            provider = agent.provider,
                            chief = agent.chief,
                            sizeDp = 12f,
                            face = agent.face,
                        )
                    },
                )
            }
            val extra = waitedOn.size - SHOWN_AGENTS
            if (extra > 0) {
                Box(
                    contentAlignment = Alignment.Center,
                    modifier =
                        Modifier
                            .height(20.dp)
                            .clip(RoundedCornerShape(SikemuxRadius.control * 0.5f))
                            .background(palette.active)
                            .padding(horizontal = 6.dp),
                ) {
                    Text(
                        text = "+$extra",
                        style = typography.ui(12f, FontWeight.Medium),
                        color = palette.secondary,
                        maxLines = 1,
                    )
                }
            }
        } else {
            Text(
                text = waitingLabel(wait),
                style = typography.ui(13f, FontWeight.Medium),
                color = palette.cmd,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f, fill = false),
            )
        }
        parts.forEachIndexed { index, part ->
            Text(text = "·", style = typography.ui(12.5f), color = palette.inkFaint, maxLines = 1)
            Text(
                text = part,
                style = typography.ui(12.5f),
                color = if (index == 0) palette.secondary else palette.tertiary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

internal fun waitedAgents(
    wait: TurnWait,
    crew: TranscriptCrew,
): List<NamedAgentInfo> {
    if (wait.kind != TurnWaitKind.AGENT) return emptyList()
    val ids = wait.agents ?: wait.agent?.let(::listOf).orEmpty()
    return ids.mapNotNull(crew::agent)
}

internal fun waitingLabel(wait: TurnWait): String =
    when (wait.kind) {
        TurnWaitKind.CI -> "Waiting on CI"
        TurnWaitKind.DEPLOY -> "Waiting on the deploy"
        TurnWaitKind.CHECK -> "Waiting on the checks"
        TurnWaitKind.AGENT -> {
            val first = ChatWords.formatHandle(wait.what)
            val more = (wait.agents?.size ?: 0) - 1
            if (more > 0) "Waiting on $first +$more" else "Waiting on $first"
        }
        TurnWaitKind.TIMER -> wait.until?.let { "Waiting until ${ChatWords.clock(it)}" } ?: "Waiting"
        TurnWaitKind.LINE -> wait.what
        TurnWaitKind.IN_USE -> "Waiting for ${wait.what}"
        TurnWaitKind.LAND -> "Waiting to land on ${wait.what}"
        TurnWaitKind.PROCESS, TurnWaitKind.WATCH, TurnWaitKind.UNKNOWN -> "Waiting on ${wait.what}"
    }

internal fun waitedParts(
    wait: TurnWait,
    nowMs: Long,
): List<String> =
    when (wait.kind) {
        TurnWaitKind.TIMER -> emptyList()
        TurnWaitKind.LINE, TurnWaitKind.LAND ->
            listOfNotNull(
                wait.place?.let(::inLineLabel),
                wait.expectedMs?.let { "~${max(1L, (it + MINUTE_MS - 1L) / MINUTE_MS)} min" },
            )
        TurnWaitKind.IN_USE -> {
            val gone = max(0L, nowMs - wait.startedAt) / MINUTE_MS
            listOfNotNull(
                wait.by?.let { "in use by ${ChatWords.formatHandle(it)}" },
                if (gone > 0L) "$gone min" else null,
            )
        }
        else -> {
            val gone = max(0L, nowMs - wait.startedAt) / MINUTE_MS
            val expected = wait.expectedMs
            if (expected != null) {
                val usual = max(1L, (expected + MINUTE_MS - 1L) / MINUTE_MS)
                listOf("$gone of ~$usual min")
            } else {
                listOf("$gone min")
            }
        }
    }

private fun inLineLabel(place: Long): String {
    if (place <= 1L) return "next in line"
    val suffix =
        when {
            place % 100L in 11L..13L -> "th"
            place % 10L == 1L -> "st"
            place % 10L == 2L -> "nd"
            place % 10L == 3L -> "rd"
            else -> "th"
        }
    return "$place$suffix in line"
}
