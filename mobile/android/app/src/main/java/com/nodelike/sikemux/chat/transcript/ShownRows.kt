package com.nodelike.sikemux.chat.transcript

import androidx.compose.runtime.Immutable
import com.nodelike.sikemux.core.ChatDetail
import com.nodelike.sikemux.core.ChatMessage
import com.nodelike.sikemux.core.ChatPart
import com.nodelike.sikemux.core.ChatRole
import com.nodelike.sikemux.core.LetterKind
import com.nodelike.sikemux.core.TeamLine
import com.nodelike.sikemux.core.WorkFold
import com.nodelike.sikemux.core.normalized

@Immutable
data class TeamRowState(
    val id: String,
    val head: TeamLine?,
    val hidden: Boolean,
    val shown: List<Int>?,
)

enum class RunOpen { Closed, Open, All }

@Immutable
data class RowFoldState(
    val summary: WorkFold?,
    val hidden: Boolean,
    val kept: List<Int>?,
)

@Immutable
data class MessageStrip(
    val at: Long?,
    val took: Long? = null,
    val rate: Double? = null,
    val text: String,
)

@Immutable
data class UnsentStatus(
    val sending: Boolean,
    val failed: Boolean,
    val problem: String? = null,
)

@Immutable
data class RowLook(
    val live: Boolean = false,
    val kept: List<Int>? = null,
    val hidden: Boolean = false,
    val summary: WorkFold? = null,
    val workOpen: Boolean = false,
    val stretchRows: List<ChatMessage> = emptyList(),
    val liveLine: LiveLine? = null,
    val underLine: Boolean = false,
    val verbChars: Int = VERB_CHARS_MIN,
    val hasResumed: Boolean = false,
    val team: TeamLine? = null,
    val teamId: String? = null,
    val teamOpen: Boolean = false,
    val teamAll: Boolean = false,
    val followsTeamLetter: Boolean = false,
    val followsOwn: Boolean = false,
    val followedByOwn: Boolean = false,
    val strip: MessageStrip? = null,
    val editable: Boolean = false,
    val editing: Boolean = false,
    val unsent: UnsentStatus? = null,
)

@Immutable
data class ShownRowEntry(
    val message: ChatMessage,
    val look: RowLook,
)

object FoldKeys {
    fun work(id: String): String = "work/$id"

    fun team(id: String): String = "team/$id"

    fun teamAll(id: String): String = "team-all/$id"

    fun whole(id: String): String = "whole/$id"

    fun sent(id: String): String = "sent/$id"

    fun notice(id: String): String = "notice/$id"

    fun answer(id: String): String = "answer/$id"

    fun wake(id: String): String = "wake/$id"

    fun more(partId: String): String = "more/$partId"

    fun call(toolCallId: String): String = "call/$toolCallId"
}

object ShownRows {
    fun teamRows(
        rows: List<ChatMessage>,
        how: (String) -> RunOpen,
    ): Map<String, TeamRowState> {
        val found = LinkedHashMap<String, TeamRowState>()
        var at = 0
        while (at < rows.size) {
            val id = rows[at].team?.id
            if (id == null) {
                at += 1
                continue
            }
            var end = at
            var line: TeamLine? = null
            while (end < rows.size && rows[end].team?.id == id) {
                line = rows[end].team?.line ?: line
                end += 1
            }
            val open = if (line != null) how(id) else RunOpen.All
            val from =
                if (open == RunOpen.Open && line != null) {
                    (at until end).firstOrNull { rows[it].id == line.from } ?: -1
                } else {
                    -1
                }
            for (index in at until end) {
                val kept = rows[index].team?.shown?.map { it.toInt() }.orEmpty()
                found[rows[index].id] =
                    TeamRowState(
                        id = id,
                        head = if (index == at) line else null,
                        hidden = if (open == RunOpen.Closed) kept.isEmpty() else index < from,
                        shown = if (open == RunOpen.Closed) kept else null,
                    )
            }
            at = end
        }
        return found
    }

    fun fold(
        row: ChatMessage,
        isWorkOpen: (String) -> Boolean,
        run: TeamRowState?,
        detail: ChatDetail = ChatDetail.QUIET,
        liveTuck: Boolean = false,
        stretchIds: Set<String> = emptySet(),
    ): RowFoldState {
        if (row.fold != null && row.fold.id in stretchIds) return stretchFold(row, row.fold)
        if (run != null) return RowFoldState(summary = null, hidden = run.hidden, kept = run.shown)
        if (liveTuck) {
            val kept =
                row.parts.mapIndexedNotNull { idx, part ->
                    if (ChatDetailFolding.partTuckedWhileLive(part)) null else idx
                }
            if (kept.size < row.parts.size) {
                return RowFoldState(summary = null, hidden = kept.isEmpty(), kept = kept)
            }
        }
        val clean = detail.normalized()
        if (clean != ChatDetail.QUIET) return RowFoldState(summary = null, hidden = false, kept = null)
        val work = row.fold ?: return RowFoldState(summary = null, hidden = false, kept = null)
        val summary = if (row.id == work.id) work else null
        if (isWorkOpen(work.id)) return RowFoldState(summary = summary, hidden = false, kept = null)
        val failed =
            row.parts.mapIndexedNotNull { idx, part ->
                if (part is ChatPart.Tool && ChatDetailFolding.isToolFailure(part)) idx else null
            }
        val shown = work.shown.map { it.toInt() }
        val kept = if (failed.isEmpty()) shown else (shown + failed).distinct().sorted()
        return RowFoldState(summary = summary, hidden = kept.isEmpty(), kept = kept)
    }

    private fun stretchFold(
        row: ChatMessage,
        work: WorkFold,
    ): RowFoldState {
        val kept = if (row.role == ChatRole.ASSISTANT) work.shown.map { it.toInt() } else emptyList()
        return RowFoldState(summary = work.takeIf { it.id == row.id }, hidden = kept.isEmpty(), kept = kept)
    }

    private fun stretchRows(
        messages: List<ChatMessage>,
        from: Int,
        id: String,
    ): List<ChatMessage> {
        var end = from + 1
        while (end < messages.size && messages[end].fold?.id == id) end += 1
        return messages.subList(from, end)
    }

    fun buildEntries(
        rows: ChatRows,
        isOpen: (String, Boolean) -> Boolean,
        detail: ChatDetail = ChatDetail.QUIET,
        live: LiveLine? = null,
        decorate: (ChatMessage, RowLook) -> RowLook = { _, look -> look },
    ): List<ShownRowEntry> {
        val clean = detail.normalized()
        val messages = rows.messages
        val teamDefaultOpen = clean == ChatDetail.FULL
        val runs =
            teamRows(messages) { id ->
                when {
                    isOpen(FoldKeys.teamAll(id), teamDefaultOpen) -> RunOpen.All
                    isOpen(FoldKeys.team(id), teamDefaultOpen) -> RunOpen.Open
                    else -> RunOpen.Closed
                }
            }
        val stretchIds = rows.stretchIds
        val running = if (clean == ChatDetail.QUIET) live?.start ?: ChatDetailFolding.liveTurnStart(rows) else null
        val liveStart = running.takeIf { live?.open != true }
        val verbs = verbColumns(messages)
        val liveId = if (rows.running) messages.lastOrNull()?.id else null
        val out = ArrayList<ShownRowEntry>(messages.size)
        for ((index, message) in messages.withIndex()) {
            val run = runs[message.id]
            val liveTuck = liveStart != null && index >= liveStart
            val fold = fold(message, { isOpen(FoldKeys.work(it), false) }, run, clean, liveTuck, stretchIds)
            val liveLine = live?.takeIf { running != null && it.start == index }
            val heads = fold.summary != null || run?.head != null || liveLine != null
            if (heads || !fold.hidden) {
                val baseLook =
                    entryLook(
                        messages,
                        index,
                        liveId,
                        run,
                        fold,
                        runs,
                        isOpen,
                        clean,
                        rows.running,
                        liveStart,
                        stretchIds,
                    )
                val opened =
                    clean == ChatDetail.QUIET && run == null && underOpenLine(message, index, live, stretchIds, isOpen)
                val look = baseLook.copy(liveLine = liveLine, underLine = opened, verbChars = verbs[index])
                out.add(ShownRowEntry(message = message, look = decorate(message, look)))
            }
        }
        return out
    }

    private fun underOpenLine(
        message: ChatMessage,
        index: Int,
        live: LiveLine?,
        stretchIds: Set<String>,
        isOpen: (String, Boolean) -> Boolean,
    ): Boolean {
        val work = message.fold ?: return live?.open == true && index >= live.start
        return work.id !in stretchIds && isOpen(FoldKeys.work(work.id), false)
    }

    private fun entryLook(
        messages: List<ChatMessage>,
        index: Int,
        liveId: String?,
        run: TeamRowState?,
        fold: RowFoldState,
        runs: Map<String, TeamRowState>,
        isOpen: (String, Boolean) -> Boolean,
        detail: ChatDetail,
        running: Boolean,
        liveStart: Int?,
        stretchIds: Set<String>,
    ): RowLook {
        val message = messages[index]
        val prev = messages.getOrNull(index - 1)
        val next = messages.getOrNull(index + 1)
        val teamHead = run?.head
        val teamDefaultOpen = detail == ChatDetail.FULL
        val stretch = fold.summary?.takeIf { it.stretch != null }
        return RowLook(
            live = message.id == liveId,
            kept = fold.kept,
            hidden = fold.hidden,
            summary = fold.summary,
            workOpen = fold.summary?.let { isOpen(FoldKeys.work(it.id), false) } == true,
            stretchRows = stretch?.let { stretchRows(messages, index, it.id) }.orEmpty(),
            hasResumed = index < messages.lastIndex || running,
            team = teamHead,
            teamId = run?.id,
            teamOpen = teamHead != null && isOpen(FoldKeys.team(run.id), teamDefaultOpen),
            teamAll = teamHead != null && isOpen(FoldKeys.teamAll(run.id), teamDefaultOpen),
            followsTeamLetter =
                followsPlainTeamLetter(prev, run, fold, runs, isOpen, detail, liveStart, index, stretchIds),
            followsOwn = message.plainlySent && prev?.plainlySent == true,
            followedByOwn = message.plainlySent && next?.plainlySent == true,
        )
    }

    private fun followsPlainTeamLetter(
        prev: ChatMessage?,
        run: TeamRowState?,
        fold: RowFoldState,
        runs: Map<String, TeamRowState>,
        isOpen: (String, Boolean) -> Boolean,
        detail: ChatDetail,
        liveStart: Int?,
        index: Int,
        stretchIds: Set<String>,
    ): Boolean {
        if (prev == null || run == null) return false
        if (run.head != null || fold.hidden || !prev.hasPlainLetter()) return false
        val prevLiveTuck = liveStart != null && (index - 1) >= liveStart
        val prevFold =
            fold(prev, { id -> isOpen(FoldKeys.work(id), false) }, runs[prev.id], detail, prevLiveTuck, stretchIds)
        return !prevFold.hidden
    }
}

internal fun ChatMessage.hasPlainLetter(): Boolean =
    letters?.any { it.kind != LetterKind.ANSWER && it.trigger == null } == true

object StripHelper {
    fun owner(
        messages: List<ChatMessage>,
        id: String,
    ): String? {
        var at = messages.indexOfFirst { it.id == id }
        if (at < 0) return null
        if (messages[at].role == ChatRole.USER) return id
        val start = at
        while (at < messages.size && messages[at].role == ChatRole.ASSISTANT) {
            if (at > start && messages[at].opensTurn != null) return null
            if (messages[at].meta != null) return messages[at].id
            at += 1
        }
        return null
    }

    fun of(
        messages: List<ChatMessage>,
        id: String,
    ): MessageStrip? {
        val index = messages.indexOfFirst { it.id == id }
        if (index < 0) return null
        val message = messages[index]
        val text = copyText(messages, index)
        if (message.role == ChatRole.USER) return MessageStrip(at = message.sentAt, text = text)
        val meta = message.meta ?: return null
        return MessageStrip(at = meta.at, took = meta.took, rate = meta.rate, text = text)
    }

    private fun messageText(message: ChatMessage): String {
        val blocks = ArrayList<String>()
        for (part in message.parts) {
            val raw =
                when (part) {
                    is ChatPart.Text -> part.text.trim()
                    is ChatPart.Thought -> part.text.trim()
                    else -> ""
                }
            if (raw.isNotEmpty()) blocks.add(raw)
        }
        message.attachments?.let { blocks.addAll(it) }
        return blocks.joinToString("\n\n")
    }

    private fun copyText(
        messages: List<ChatMessage>,
        index: Int,
    ): String {
        val message = messages[index]
        if (message.role == ChatRole.USER) return messageText(message)
        val meta = message.meta ?: return ""
        val from = messages.indexOfFirst { it.id == meta.from }.takeIf { it >= 0 } ?: index
        val start = minOf(from, index)
        return (start..index).mapNotNull { i -> messageText(messages[i]).takeIf { it.isNotEmpty() } }
            .joinToString("\n\n")
    }
}
