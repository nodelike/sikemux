package com.nodelike.sikemux.chat.transcript

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.ChatDetail
import com.nodelike.sikemux.core.TeamAgent
import com.nodelike.sikemux.core.TeamLine
import com.nodelike.sikemux.core.normalized
import com.nodelike.sikemux.design.AgentInlinePill
import com.nodelike.sikemux.design.AgentSourceKind
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.Hairline
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.resolveAgentSource
import com.nodelike.sikemux.haptics.Haptics
import kotlin.math.roundToInt

internal fun openableAgentId(
    agentId: String?,
    provider: String,
    name: String? = null,
): String? {
    val id = agentId?.takeIf { it.isNotBlank() } ?: return null
    val source = resolveAgentSource(provider = provider, agentId = id, name = name)
    return if (source == AgentSourceKind.Agent) id else null
}

@Composable
internal fun LetterSenderPill(
    agentId: String?,
    provider: String,
    name: String,
    crew: TranscriptCrew,
    onOpenAgent: ((String) -> Unit)? = null,
    markSizeDp: Float = 14f,
) {
    val known = crew.agent(agentId)
    val resolvedProvider = provider.ifBlank { known?.provider.orEmpty() }
    val targetId = openableAgentId(agentId, resolvedProvider, name)
    AgentInlinePill(
        agentName = ChatWords.formatHandle(name),
        onClick =
            if (targetId != null && onOpenAgent != null) {
                {
                    Haptics.tabSwitch()
                    onOpenAgent(targetId)
                }
            } else {
                null
            },
        mark = {
            AgentMarkIcon(
                provider = resolvedProvider,
                chief = known?.chief == true,
                sizeDp = markSizeDp,
                face = known?.face,
                agentId = agentId,
                name = name,
            )
        },
    )
}

@Composable
internal fun LetterFrame(
    separated: Boolean = false,
    modifier: Modifier = Modifier,
    content: @Composable () -> Unit,
) {
    val rule = SikemuxTheme.palette.ink.copy(alpha = 0.14f)
    Box(
        modifier =
            modifier
                .fillMaxWidth()
                .padding(start = 4.dp)
                .drawBehind {
                    val stroke = 1.dp.toPx()
                    drawLine(
                        color = rule,
                        start = Offset(stroke / 2f, 0f),
                        end = Offset(stroke / 2f, size.height),
                        strokeWidth = stroke,
                    )
                }
                .padding(start = 12.dp, top = 2.dp, bottom = 2.dp),
    ) {
        Column(modifier = Modifier.fillMaxWidth()) {
            if (separated) {
                Hairline(color = rule, modifier = Modifier.padding(bottom = 8.dp))
            }
            content()
        }
    }
}

@Composable
fun TeamFoldLineRow(
    line: TeamLine,
    open: Boolean,
    all: Boolean,
    onToggle: () -> Unit,
    onShowAll: () -> Unit,
    modifier: Modifier = Modifier,
    crew: TranscriptCrew = TranscriptCrew.Empty,
    onOpenAgent: ((String) -> Unit)? = null,
    detail: ChatDetail = ChatDetail.QUIET,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val quietClosed = detail.normalized() == ChatDetail.QUIET && !open
    val countLabel = if (line.messages == 1L) "1 message" else "${line.messages} messages"
    val latest = line.latest
    val latestId = latest?.agentId?.takeIf { it.isNotEmpty() }
    val alone = latestId != null && line.agents.size == 1 && line.more == 0L
    val said = teamFoldSaidText(line, latestId)
    Column(modifier = modifier.fillMaxWidth().padding(top = 6.dp, bottom = 2.dp)) {
        Row(
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            verticalAlignment = Alignment.CenterVertically,
            modifier =
                Modifier
                    .fillMaxWidth()
                    .height(28.dp)
                    .clickable {
                        Haptics.treeFold(!open)
                        onToggle()
                    },
        ) {
            BrandMark(
                vector = PhoneIcons.Chevron,
                size = 10.dp,
                tint = palette.inkDim,
                modifier = Modifier.rotate(if (open) 90f else 0f),
            )
            if (!alone && (line.agents.isNotEmpty() || line.more > 0L)) {
                TeamFoldAgentMarks(agents = line.agents, more = line.more, crew = crew)
            }
            Text(
                text = countLabel,
                style = typography.ui(12.5f, FontWeight.SemiBold),
                color = if (quietClosed) palette.inkDim else palette.ink,
            )
            if (latest != null && latestId != null) {
                val cli = line.agents.firstOrNull { it.agentId == latestId }?.cli.orEmpty()
                LetterSenderPill(
                    agentId = latestId,
                    provider = cli,
                    name = latest.name,
                    crew = crew,
                    onOpenAgent = onOpenAgent,
                    markSizeDp = 13f,
                )
            }
            Text(
                text = said,
                style = typography.ui(12.5f),
                color = palette.inkDim,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
            )
            line.took?.let { tookMs ->
                Text(text = formatRunTook(tookMs), style = typography.ui(12f), color = palette.inkDim)
            }
        }
        if (open && !all && line.earlier > 0L) {
            Text(
                text = "Show ${line.earlier} earlier",
                style = typography.ui(12f),
                color = palette.inkDim,
                modifier =
                    Modifier
                        .padding(start = 18.dp, top = 4.dp)
                        .clickable(onClick = onShowAll),
            )
        }
    }
}

@Composable
private fun TeamFoldAgentMarks(
    agents: List<TeamAgent>,
    more: Long,
    crew: TranscriptCrew,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(
        horizontalArrangement = Arrangement.spacedBy(2.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        agents.forEach { agent ->
            val known = crew.agent(agent.agentId)
            AgentMarkIcon(
                provider = agent.cli,
                chief = known?.chief == true,
                sizeDp = 15f,
                face = known?.face,
                agentId = agent.agentId,
            )
        }
        if (more > 0L) {
            Text(text = "+$more", style = typography.ui(11f), color = palette.inkDim)
        }
    }
}

private fun formatRunTook(ms: Long): String {
    if (ms < 60_000L) return ChatWords.duration(ms.toDouble())
    val mins = (ms / 60_000.0).roundToInt()
    return if (mins < 60) "${mins}m" else "${mins / 60}h ${mins % 60}m"
}

@Composable
internal fun MessageActionStrip(
    strip: MessageStrip,
    mine: Boolean,
    onEdit: (() -> Unit)? = null,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val context = LocalContext.current
    var copied by remember(strip.text) { mutableStateOf(false) }

    Row(
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.fillMaxWidth().height(26.dp).padding(top = 6.dp),
    ) {
        if (mine) Spacer(modifier = Modifier.weight(1f))
        Box(
            contentAlignment = Alignment.Center,
            modifier =
                Modifier
                    .size(24.dp)
                    .clip(RoundedCornerShape(7.dp))
                    .clickable {
                        copyToClipboard(context, strip.text, label = "Message")
                        Haptics.copy()
                        copied = true
                    },
        ) {
            BrandMark(
                vector = if (copied) PhoneIcons.Check else PhoneIcons.Copy,
                size = 14.dp,
                tint = if (copied) palette.live else palette.inkFaint,
            )
        }
        if (onEdit != null) {
            Box(
                contentAlignment = Alignment.Center,
                modifier = Modifier.size(24.dp).clip(RoundedCornerShape(7.dp)).clickable(onClick = onEdit),
            ) {
                BrandMark(vector = PhoneIcons.Pencil, size = 14.dp, tint = palette.inkFaint)
            }
        }
        strip.at?.let { at ->
            val label =
                strip.took?.let { "${ChatWords.sent(at)} · took ${ChatWords.duration(it.toDouble())}" }
                    ?: ChatWords.sent(at)
            Text(text = label, style = typography.ui(11f), color = palette.inkDim)
        }
        if (!mine && strip.rate != null) {
            Spacer(modifier = Modifier.weight(1f))
            Text(
                text = ChatWords.rate(strip.rate),
                style = typography.mono(11f).copy(fontStyle = FontStyle.Italic),
                color = palette.inkDim,
            )
        }
    }
}

private fun teamFoldSaidText(
    line: TeamLine,
    latestId: String?,
): String {
    val latest = line.latest ?: return ""
    return if (latestId != null) latest.text else "${ChatWords.formatHandle(latest.name)}: ${latest.text}"
}
