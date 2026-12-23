package com.nodelike.sikemux.chat.transcript

import com.nodelike.sikemux.core.AgentLetter
import com.nodelike.sikemux.core.ChatDetail
import com.nodelike.sikemux.core.ChatMessage
import com.nodelike.sikemux.core.ChatPart
import com.nodelike.sikemux.core.ChatRole
import com.nodelike.sikemux.core.LetterKind
import com.nodelike.sikemux.core.NoticeSeverity
import com.nodelike.sikemux.core.ToolStatus
import com.nodelike.sikemux.core.normalized

internal object ChatDetailFolding {
    fun isTuckableSystemRow(row: ChatMessage): Boolean {
        val letters = row.letters
        if (!letters.isNullOrEmpty()) {
            return letters.all { letter ->
                letter.kind != LetterKind.ANSWER &&
                    (letter.trigger == null || letter.trigger.request == null)
            }
        }
        if (row.role != ChatRole.ASSISTANT || row.fold != null) return false
        if (row.parts.isEmpty()) return false
        return row.parts.all(::isTuckableSystemPart)
    }

    private fun isTuckableSystemPart(part: ChatPart): Boolean =
        when (part) {
            is ChatPart.Notice -> true
            is ChatPart.Tasks -> true
            is ChatPart.AgentNotice ->
                part.notice.severity == NoticeSeverity.INFO &&
                    part.notice.closedCard == null &&
                    part.notice.signIn == null
            else -> false
        }

    fun tuckedByFollowingWork(
        messages: List<ChatMessage>,
        detail: ChatDetail,
        isWorkOpen: (String) -> Boolean,
    ): Map<Int, String> {
        if (detail.normalized() != ChatDetail.QUIET) return emptyMap()
        val tucked = HashMap<Int, String>()
        for ((index, row) in messages.withIndex()) {
            val fold = row.fold
            if (fold != null && row.id == fold.id && !isWorkOpen(fold.id)) {
                var cursor = index - 1
                while (cursor >= 0 && isTuckableSystemRow(messages[cursor])) {
                    tucked[cursor] = fold.id
                    cursor -= 1
                }
            }
        }
        return tucked
    }

    fun precedingSystemCount(
        messages: List<ChatMessage>,
        workIndex: Int,
        detail: ChatDetail,
    ): Int {
        if (detail.normalized() != ChatDetail.QUIET) return 0
        var count = 0
        var cursor = workIndex - 1
        while (cursor >= 0 && isTuckableSystemRow(messages[cursor])) {
            count += 1
            cursor -= 1
        }
        return count
    }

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

    fun extraMessagesLabel(count: Int): String = if (count == 1) "1 message" else "$count messages"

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
