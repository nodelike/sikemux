package com.nodelike.sikemux.chat.transcript

import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.Color
import com.nodelike.sikemux.core.SubagentCard
import com.nodelike.sikemux.core.SubagentState
import com.nodelike.sikemux.design.SikemuxTheme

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
internal fun subagentStatusInk(state: SubagentState): Color =
    when (state) {
        SubagentState.FAILED, SubagentState.DISCONNECTED -> SikemuxTheme.palette.danger
        else -> SikemuxTheme.palette.tertiary
    }
