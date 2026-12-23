package com.nodelike.sikemux.chat.transcript

import com.nodelike.sikemux.core.AgentLetter
import com.nodelike.sikemux.core.ChatPart
import com.nodelike.sikemux.core.ChatRole
import com.nodelike.sikemux.core.ToolStatus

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

    fun liveThoughtPeek(rows: ChatRows): String? {
        val start = liveTurnStart(rows) ?: return null
        return rows.messages
            .subList(start, rows.messages.size)
            .asReversed()
            .asSequence()
            .flatMap { it.parts.asReversed().asSequence() }
            .filterIsInstance<ChatPart.Thought>()
            .mapNotNull { thoughtPreview(it.text, maxChars = 88) }
            .firstOrNull()
    }

    fun thoughtPreview(
        text: String,
        maxChars: Int = 96,
    ): String? {
        val first =
            text.lineSequence()
                .map { it.trim() }
                .firstOrNull { it.isNotEmpty() }
                ?: return null
        val cleaned =
            first
                .replace("**", "")
                .replace("__", "")
                .replace("`", "")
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
