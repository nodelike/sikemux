package com.nodelike.sikemux.chat.transcript

import androidx.compose.runtime.Immutable
import com.nodelike.sikemux.core.AgentLetter
import com.nodelike.sikemux.core.ChatMessage
import com.nodelike.sikemux.core.ChatPart
import com.nodelike.sikemux.core.ChatRole
import com.nodelike.sikemux.core.DeliverableSet
import com.nodelike.sikemux.core.LetterKind
import com.nodelike.sikemux.core.PageRef
import com.nodelike.sikemux.core.TeamLine
import com.nodelike.sikemux.core.WorkFold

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

    fun subagent(sessionId: String): String = "subagent/$sessionId"

    fun notice(id: String): String = "notice/$id"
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
    ): RowFoldState {
        if (run != null) return RowFoldState(summary = null, hidden = run.hidden, kept = run.shown)
        val work = row.fold ?: return RowFoldState(summary = null, hidden = false, kept = null)
        val summary = if (row.id == work.id) work else null
        if (isWorkOpen(work.id)) return RowFoldState(summary = summary, hidden = false, kept = null)
        val kept = work.shown.map { it.toInt() }
        return RowFoldState(summary = summary, hidden = kept.isEmpty(), kept = kept)
    }

    fun buildEntries(
        rows: ChatRows,
        isOpen: (String, Boolean) -> Boolean,
        decorate: (ChatMessage, RowLook) -> RowLook = { _, look -> look },
    ): List<ShownRowEntry> {
        val messages = rows.messages
        val runs =
            teamRows(messages) { id ->
                when {
                    isOpen(FoldKeys.teamAll(id), false) -> RunOpen.All
                    isOpen(FoldKeys.team(id), false) -> RunOpen.Open
                    else -> RunOpen.Closed
                }
            }
        val liveId = if (rows.running) messages.lastOrNull()?.id else null
        val out = ArrayList<ShownRowEntry>(messages.size)
        for ((index, message) in messages.withIndex()) {
            val run = runs[message.id]
            val fold = fold(message, { isOpen(FoldKeys.work(it), false) }, run)
            if (fold.hidden && fold.summary == null && run?.head == null) continue
            val baseLook =
                entryLook(
                    messages = messages,
                    index = index,
                    liveId = liveId,
                    run = run,
                    fold = fold,
                    runs = runs,
                    isOpen = isOpen,
                )
            out.add(ShownRowEntry(message = message, look = decorate(message, baseLook)))
        }
        return out
    }

    private fun entryLook(
        messages: List<ChatMessage>,
        index: Int,
        liveId: String?,
        run: TeamRowState?,
        fold: RowFoldState,
        runs: Map<String, TeamRowState>,
        isOpen: (String, Boolean) -> Boolean,
    ): RowLook {
        val message = messages[index]
        val prev = messages.getOrNull(index - 1)
        val next = messages.getOrNull(index + 1)
        val teamHead = run?.head
        return RowLook(
            live = message.id == liveId,
            kept = fold.kept,
            hidden = fold.hidden,
            summary = fold.summary,
            workOpen = fold.summary?.let { isOpen(FoldKeys.work(it.id), false) } == true,
            team = teamHead,
            teamId = run?.id,
            teamOpen = teamHead != null && isOpen(FoldKeys.team(run.id), false),
            teamAll = teamHead != null && isOpen(FoldKeys.teamAll(run.id), false),
            followsTeamLetter = followsPlainTeamLetter(prev, run, fold, runs, isOpen),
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
    ): Boolean {
        if (prev == null || run == null) return false
        if (run.head != null || fold.hidden || !prev.hasPlainLetter()) return false
        return !fold(prev, { id -> isOpen(FoldKeys.work(id), false) }, runs[prev.id]).hidden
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

@Immutable
sealed interface PartGroup {
    val id: String

    @Immutable
    data class Tools(override val id: String, val parts: List<ChatPart.Tool>) : PartGroup

    @Immutable
    data class Pages(override val id: String, val pages: List<PageRef>) : PartGroup

    @Immutable
    data class Deliverables(override val id: String, val set: DeliverableSet) : PartGroup

    @Immutable
    data class Single(val part: ChatPart) : PartGroup {
        override val id: String get() = part.partId
    }

    companion object {
        fun of(
            parts: List<ChatPart>,
            apart: Set<String> = emptySet(),
        ): List<PartGroup> {
            val groups = ArrayList<PartGroup>()
            for (part in parts) appendPart(groups, part, apart)
            return groups
        }

        private fun appendPart(
            groups: MutableList<PartGroup>,
            part: ChatPart,
            apart: Set<String>,
        ) {
            val last = groups.lastOrNull()
            when {
                part is ChatPart.Tool && part.page != null ->
                    if (last is Pages) {
                        groups[groups.lastIndex] = last.copy(pages = last.pages + part.page)
                    } else {
                        groups.add(Pages(part.id, listOf(part.page)))
                    }
                part is ChatPart.Tool && part.deliverables != null && part.deliverables.items.isNotEmpty() ->
                    groups.add(Deliverables(part.id, part.deliverables))
                part is ChatPart.Tool && part.gif == null && (part.sent == null || part.id !in apart) ->
                    if (last is Tools) {
                        groups[groups.lastIndex] = last.copy(parts = last.parts + part)
                    } else {
                        groups.add(Tools(part.id, listOf(part)))
                    }
                else -> groups.add(Single(part))
            }
        }
    }
}

@Immutable
sealed interface LetterGroup {
    val at: Int

    @Immutable
    data class Answers(override val at: Int, val answers: List<AgentLetter>) : LetterGroup

    @Immutable
    data class Single(override val at: Int, val letter: AgentLetter) : LetterGroup

    companion object {
        fun of(letters: List<AgentLetter>): List<LetterGroup> {
            val groups = ArrayList<LetterGroup>()
            for ((index, letter) in letters.withIndex()) {
                val last = groups.lastOrNull()
                if (letter.kind != LetterKind.ANSWER) {
                    groups.add(Single(index, letter))
                } else if (last is Answers && last.answers.firstOrNull()?.agentId == letter.agentId) {
                    groups[groups.lastIndex] = last.copy(answers = last.answers + letter)
                } else {
                    groups.add(Answers(index, listOf(letter)))
                }
            }
            return groups
        }
    }
}
