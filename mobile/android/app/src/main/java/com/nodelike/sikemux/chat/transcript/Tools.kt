package com.nodelike.sikemux.chat.transcript

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.ToolFamily
import com.nodelike.sikemux.core.ToolIntent
import com.nodelike.sikemux.core.ToolRow
import com.nodelike.sikemux.design.ShimmerText
import com.nodelike.sikemux.design.SikemuxTheme

@Composable
internal fun ToolRowTarget(
    row: ToolRow,
    running: Boolean,
    provider: String,
    crew: TranscriptCrew,
    onOpenAgent: (String) -> Unit,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val agents = row.agents
    val namesAgent = row.family == ToolFamily.AGENTS && row.subject == row.target
    val target = if (namesAgent) ChatWords.formatHandle(row.target) else row.target
    when {
        !agents.isNullOrEmpty() ->
            AgentToolTargets(
                row = row,
                agents = agents,
                running = running,
                provider = provider,
                crew = crew,
                onOpenAgent = onOpenAgent,
                modifier = modifier,
            )
        running -> {
            val runningLabel = target + (row.detail?.let { " $it" }.orEmpty())
            ShimmerText(
                text = runningLabel,
                style = typography.mono(11.5f),
                baseColor = palette.inkDim,
                highlightColor = palette.ink,
                modifier = modifier,
            )
        }
        else ->
            Row(
                horizontalArrangement = Arrangement.spacedBy(4.dp),
                verticalAlignment = Alignment.CenterVertically,
                modifier = modifier,
            ) {
                Text(
                    text = target,
                    style = typography.mono(11.5f),
                    color = palette.ink,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                row.detail?.let { detail ->
                    Text(
                        text = detail,
                        style = typography.mono(11.5f),
                        color = palette.inkDim,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
    }
}

@Composable
private fun AgentToolTargets(
    row: ToolRow,
    agents: List<String>,
    running: Boolean,
    provider: String,
    crew: TranscriptCrew,
    onOpenAgent: (String) -> Unit,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val started = row.intent == ToolIntent.START
    val textStyle = if (started) typography.ui(12.5f) else typography.mono(11.5f)
    Row(
        horizontalArrangement = Arrangement.spacedBy(4.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier = modifier,
    ) {
        AgentPillsRow(row = row, agents = agents, provider = provider, crew = crew, onOpenAgent = onOpenAgent)
        row.detail?.let { detail ->
            if (started && running) {
                ShimmerText(
                    text = detail,
                    style = textStyle,
                    baseColor = palette.inkDim,
                    highlightColor = palette.ink,
                    modifier = Modifier.weight(1f, fill = false).padding(start = 4.dp),
                )
            } else {
                Text(
                    text = detail,
                    style = textStyle,
                    color = if (started) palette.ink else palette.inkDim,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f, fill = false).padding(start = 4.dp),
                )
            }
        }
        if (started && row.model != null) {
            Text(
                text = "· ${ChatWords.modelName(row.model)}",
                style = textStyle,
                color = palette.inkDim,
                maxLines = 1,
            )
        }
    }
}
