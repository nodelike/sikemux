package com.nodelike.sikemux.chat.transcript

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.ChatMessage
import com.nodelike.sikemux.core.SubagentCard
import com.nodelike.sikemux.core.SubagentState
import com.nodelike.sikemux.design.AgentInlinePill
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.ShimmerText
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.mixedWith
import com.nodelike.sikemux.haptics.Haptics

fun SubagentCard.headlineText(): String = task.lineSequence().firstOrNull()?.trim().orEmpty()

fun SubagentCard.activityText(): String {
    val tool = lastTool
    if (tool != null) {
        return "${ChatWords.toolKind(tool)} ${tool.row.target}".trim()
    }
    return headlineText()
}

fun SubagentCard.costLabel(): String? {
    val pieces = ArrayList<String>(3)
    model?.let { pieces.add(ChatWords.modelName(it)) }
    tokens?.takeIf { it > 0L }?.let { pieces.add("${ChatWords.tokens(it)} tokens") }
    if (calls > 0L) pieces.add(ChatWords.callCount(calls.toInt()))
    return if (pieces.isEmpty()) null else pieces.joinToString(" · ")
}

internal fun subagentStatusWord(state: SubagentState): String =
    when (state) {
        SubagentState.RUNNING -> "working"
        SubagentState.COMPLETED -> "done"
        SubagentState.FAILED -> "failed"
        SubagentState.CANCELLED -> "stopped"
        SubagentState.DISCONNECTED -> "lost"
        SubagentState.UNKNOWN -> ""
    }

@Composable
fun SubagentCardRow(
    subagent: SubagentCard,
    provider: String,
    subagentRows: List<ChatMessage>,
    open: Boolean,
    onToggle: () -> Unit,
    onOpenSubagentChat: ((String) -> Unit)? = null,
    expandedContent: @Composable (List<ChatMessage>) -> Unit,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val running = subagent.state == SubagentState.RUNNING
    val row = subagent.lastTool?.row
    val doing =
        remember(running, row, subagent.task) {
            if (!running) {
                null
            } else {
                row?.activity ?: row?.subject ?: row?.target?.takeIf { it.isNotBlank() }
                    ?: subagent.headlineText().ifEmpty { "Working…" }
            }
        }
    val cost = remember(subagent.model, subagent.tokens, subagent.calls) { subagent.costLabel() }
    val handle = remember(subagent.name) { ChatWords.formatHandle(subagent.name) }
    val shape = RoundedCornerShape(10.dp)

    Column(
        modifier =
            modifier
                .fillMaxWidth()
                .padding(vertical = 4.dp)
                .clip(shape)
                .background(palette.raised.copy(alpha = 0.55f)),
    ) {
        Row(
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.CenterVertically,
            modifier =
                Modifier
                    .fillMaxWidth()
                    .defaultMinSize(minHeight = 36.dp)
                    .clickable {
                        Haptics.treeFold(!open)
                        onToggle()
                    }
                    .padding(horizontal = 10.dp, vertical = 6.dp),
        ) {
            AgentInlinePill(
                agentName = handle,
                onClick =
                    onOpenSubagentChat?.let { nav ->
                        {
                            Haptics.tabSwitch()
                            nav(subagent.sessionId)
                        }
                    },
                mark = {
                    val icon = PhoneIcons.agentMark(provider) ?: PhoneIcons.Agent
                    val tint = if (PhoneIcons.isMulticolor(icon.name)) null else palette.secondary
                    BrandMark(vector = icon, size = 13.dp, tint = tint)
                },
                modifier = Modifier.widthIn(max = 140.dp),
            )
            if (doing != null) {
                ShimmerText(
                    text = doing,
                    style = typography.ui(12.5f, FontWeight.Medium),
                    baseColor = palette.inkDim,
                    highlightColor = palette.ink,
                    modifier = Modifier.weight(1f),
                )
            } else {
                Row(
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    modifier = Modifier.weight(1f),
                ) {
                    val headline = subagent.headlineText()
                    if (headline.isNotEmpty()) {
                        Text(
                            text = headline,
                            style = typography.ui(12.5f),
                            color = palette.inkDim,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f, fill = false),
                        )
                    }
                    SubagentEndBadge(state = subagent.state)
                }
            }
            if (cost != null) {
                Text(
                    text = cost,
                    style = typography.ui(11.5f),
                    color = palette.inkFaint,
                    maxLines = 1,
                )
            }
            BrandMark(
                vector = PhoneIcons.Chevron,
                size = 11.dp,
                tint = palette.inkDim,
                modifier = Modifier.rotate(if (open) 90f else 0f),
            )
        }
        if (open) {
            Column(
                modifier =
                    Modifier
                        .fillMaxWidth()
                        .padding(start = 24.dp, end = 10.dp, top = 2.dp, bottom = 8.dp),
            ) {
                if (subagentRows.isEmpty()) {
                    Text(
                        text = "No output yet.",
                        style = typography.ui(12.5f),
                        color = palette.inkFaint,
                        modifier = Modifier.padding(vertical = 6.dp),
                    )
                } else {
                    expandedContent(subagentRows)
                }
            }
        }
    }
}

@Composable
private fun SubagentEndBadge(state: SubagentState) {
    val palette = SikemuxTheme.palette
    val loud = state == SubagentState.FAILED || state == SubagentState.DISCONNECTED
    val tint =
        when (state) {
            SubagentState.COMPLETED -> palette.live.mixedWith(palette.inkFaint, 0.58f)
            SubagentState.FAILED, SubagentState.DISCONNECTED -> palette.danger
            SubagentState.RUNNING -> palette.accent.mixedWith(palette.inkFaint, 0.62f)
            else -> palette.inkFaint
        }
    val icon =
        when (state) {
            SubagentState.RUNNING -> PhoneIcons.Hourglass
            SubagentState.COMPLETED -> PhoneIcons.Check
            SubagentState.FAILED -> PhoneIcons.Warning
            SubagentState.DISCONNECTED -> PhoneIcons.Plug
            else -> PhoneIcons.Close
        }
    Row(
        horizontalArrangement = Arrangement.spacedBy(5.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        BrandMark(vector = icon, size = 12.dp, tint = tint)
        Text(
            text = subagentStatusWord(state),
            style = SikemuxTheme.typography.ui(12.5f),
            color = if (loud) tint else palette.inkDim,
            maxLines = 1,
        )
    }
}
