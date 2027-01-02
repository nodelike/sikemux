package com.nodelike.sikemux.chat.transcript

import androidx.compose.runtime.Immutable
import com.nodelike.sikemux.core.ChatDetail
import com.nodelike.sikemux.core.ChatPart
import com.nodelike.sikemux.core.ChatRole
import com.nodelike.sikemux.core.normalized

// The line over a turn's running work: what the agent does now and since when the turn runs. It stands on the row at
// `start`, the one its settled line will stand on. `calls` are what it folds, and `peek` the newest thought. While the
// turn waits for the person, `waitsSince` is from when, or 0 before the core has said.
@Immutable
data class LiveLine(
    val start: Int = 0,
    val doing: DoingLine? = null,
    val sinceMs: Long? = null,
    val peek: String? = null,
    val open: Boolean = false,
    val calls: List<ChatPart.Tool> = emptyList(),
    val thinking: Boolean = false,
    val waitsSince: Long? = null,
) {
    val workedMs: Long?
        get() = if (waitsSince == null || sinceMs == null) null else (waitsSince - sinceMs).takeIf { it >= 1_000L }
}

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
            else -> false
        }

    private fun isRoutineTool(part: ChatPart.Tool): Boolean {
        val kept =
            part.page != null ||
                part.deliverables != null ||
                part.app != null ||
                part.gif != null
        return !kept
    }

    fun hasLiveWork(rows: ChatRows): Boolean {
        val start = liveTurnStart(rows) ?: return false
        for (idx in start until rows.messages.size) {
            if (rows.messages[idx].parts.any(::partTuckedWhileLive)) return true
        }
        return false
    }

    // The newest finished sentence of the running work, until the reply's own words start after it. Before any sentence
    // is finished it is the one being written.
    private fun liveThoughtPeek(
        rows: ChatRows,
        start: Int,
    ): String? {
        val latestFirst =
            (rows.messages.lastIndex downTo start).asSequence().flatMap { rows.messages[it].parts.asReversed() }
        var writing: String? = null
        val work = latestFirst.takeWhile { it !is ChatPart.Text || it.text.isBlank() }
        for ((index, part) in work.withIndex()) {
            if (part !is ChatPart.Thought) continue
            val latest = ThoughtSentences.latest(part.text, ended = index > 0)
            if (latest.done != null) return ThoughtSentences.clipped(latest.done)
            writing = writing ?: latest.writing
        }
        return writing?.let(ThoughtSentences::clipped)
    }

    // The line at the head of the running turn's work, where the work folds and there is some.
    fun liveLine(
        rows: ChatRows,
        detail: ChatDetail,
        doing: DoingLine?,
        sinceMs: Long,
        open: Boolean,
        waitsSince: Long? = null,
    ): LiveLine? {
        if (detail.normalized() != ChatDetail.QUIET || !hasLiveWork(rows)) return null
        val start = liveTurnStart(rows) ?: return null
        val work = rows.messages.subList(start, rows.messages.size).flatMap { it.parts }
        return LiveLine(
            start = start,
            doing = doing,
            sinceMs = sinceMs,
            peek = liveThoughtPeek(rows, start),
            open = open,
            calls = work.filterIsInstance<ChatPart.Tool>().filter(::partTuckedWhileLive),
            thinking = work.lastOrNull() is ChatPart.Thought,
            waitsSince = waitsSince,
        )
    }

    // A thought's words without the marks markdown sets them in.
    fun plainThought(text: String): String = text.replace("**", "").replace("__", "").replace("`", "").trim()
}
