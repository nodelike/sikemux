package com.nodelike.sikemux.chat.transcript

import androidx.compose.runtime.Immutable
import com.nodelike.sikemux.core.AgentLetter
import com.nodelike.sikemux.core.ChatDetail
import com.nodelike.sikemux.core.ChatPart
import com.nodelike.sikemux.core.ChatRole
import com.nodelike.sikemux.core.SubagentState
import com.nodelike.sikemux.core.ToolStatus
import com.nodelike.sikemux.core.normalized

// The line over a turn's running work: what the agent does now and since when the turn runs. It stands on the row at
// `start`, the one its settled line will stand on.
@Immutable
data class LiveLine(
    val start: Int = 0,
    val doing: DoingLine? = null,
    val sinceMs: Long? = null,
    val peek: String? = null,
    val open: Boolean = false,
)

internal object ChatDetailFolding {
    fun liveTurnStart(rows: ChatRows): Int? {
        if (!rows.running) return null
        val messages = rows.messages
        if (messages.isEmpty()) return null
        var start = messages.size
        for (idx in messages.lastIndex downTo 0) {
            val row = messages[idx]
            if (row.role == ChatRole.USER || !row.letters.isNullOrEmpty() || row.fold != null) break
            start = idx
        }
        return if (start < messages.size) start else null
    }

    fun partTuckedWhileLive(part: ChatPart): Boolean =
        when (part) {
            is ChatPart.Thought -> true
            is ChatPart.Tool -> isRoutineTool(part)
            is ChatPart.Notice -> true
            is ChatPart.Tasks -> true
            is ChatPart.Subagent -> part.subagent.state != SubagentState.RUNNING
            else -> false
        }

    private fun isRoutineTool(part: ChatPart.Tool): Boolean {
        val kept =
            part.page != null ||
                part.deliverables != null ||
                part.app != null ||
                part.gif != null ||
                part.sent != null ||
                isToolFailure(part)
        return !kept
    }

    fun isToolFailure(part: ChatPart.Tool): Boolean = part.failure != null || part.tool.status == ToolStatus.FAILED

    fun hasLiveWork(rows: ChatRows): Boolean {
        val start = liveTurnStart(rows) ?: return false
        for (idx in start until rows.messages.size) {
            if (rows.messages[idx].parts.any(::partTuckedWhileLive)) return true
        }
        return false
    }

    // The latest thought of the running work, until the reply's own words start after it.
    private fun liveThoughtPeek(
        rows: ChatRows,
        start: Int,
    ): String? {
        val latestFirst =
            (rows.messages.lastIndex downTo start).asSequence().flatMap { rows.messages[it].parts.asReversed() }
        for (part in latestFirst) {
            if (part is ChatPart.Text && part.text.isNotBlank()) return null
            if (part is ChatPart.Thought) thoughtPreview(part.text, maxChars = 88)?.let { return it }
        }
        return null
    }

    // The line at the head of the running turn's work, where the work folds and there is some.
    fun liveLine(
        rows: ChatRows,
        detail: ChatDetail,
        doing: DoingLine?,
        sinceMs: Long,
        open: Boolean,
    ): LiveLine? {
        if (detail.normalized() != ChatDetail.QUIET || !hasLiveWork(rows)) return null
        val start = liveTurnStart(rows) ?: return null
        return LiveLine(start, doing, sinceMs, liveThoughtPeek(rows, start), open)
    }

    // A thought's words without the marks markdown sets them in.
    fun plainThought(text: String): String = text.replace("**", "").replace("__", "").replace("`", "").trim()

    private fun thoughtPreview(
        text: String,
        maxChars: Int = 96,
    ): String? {
        val first =
            text.lineSequence()
                .map { it.trim() }
                .firstOrNull { it.isNotEmpty() }
                ?: return null
        val cleaned =
            plainThought(first)
                .trimStart('#', '-', '*', '>', ' ')
                .trim()
        if (cleaned.isEmpty()) return null
        return if (cleaned.length <= maxChars) cleaned else cleaned.take(maxChars - 1).trimEnd() + "…"
    }

    fun questionHeadline(
        answers: List<AgentLetter>,
        maxChars: Int = 72,
    ): String? {
        val raw = answers.firstOrNull { !it.question.isNullOrBlank() }?.question ?: return null
        return thoughtPreview(raw, maxChars = maxChars)
    }

    fun attachmentCountLabel(count: Int): String = if (count == 1) "1 attachment" else "$count attachments"

    fun resumedHandle(
        agentName: String?,
        provider: String,
        chief: Boolean,
    ): String {
        if (chief) return "@Chief"
        val clean = agentName?.trim().orEmpty()
        return if (clean.isNotEmpty()) ChatWords.formatHandle(clean) else ChatWords.formatHandle(provider)
    }
}
