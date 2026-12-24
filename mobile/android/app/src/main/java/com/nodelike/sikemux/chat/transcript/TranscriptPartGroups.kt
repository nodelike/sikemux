package com.nodelike.sikemux.chat.transcript

import androidx.compose.runtime.Immutable
import com.nodelike.sikemux.core.AgentLetter
import com.nodelike.sikemux.core.ChatPart
import com.nodelike.sikemux.core.DeliverableSet
import com.nodelike.sikemux.core.LetterKind
import com.nodelike.sikemux.core.PageRef

@Immutable
sealed interface PartGroup {
    val id: String

    @Immutable
    data class Trace(override val id: String, val parts: List<ChatPart>, val tucked: Boolean) : PartGroup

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
            tucked: Set<String> = emptySet(),
        ): List<PartGroup> {
            val groups = ArrayList<PartGroup>()
            for (part in parts) appendPart(groups, part, apart, tucked)
            return groups
        }

        private fun appendPart(
            groups: MutableList<PartGroup>,
            part: ChatPart,
            apart: Set<String>,
            tucked: Set<String>,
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
                part.partId in tucked -> appendTraced(groups, part, tucked = true)
                part is ChatPart.Thought || part is ChatPart.Subagent || isCall(part, apart) ->
                    appendTraced(groups, part, tucked = false)
                else -> groups.add(Single(part))
            }
        }

        private fun isCall(
            part: ChatPart,
            apart: Set<String>,
        ): Boolean = part is ChatPart.Tool && part.gif == null && (part.sent == null || part.id !in apart)

        private fun appendTraced(
            groups: MutableList<PartGroup>,
            part: ChatPart,
            tucked: Boolean,
        ) {
            val last = groups.lastOrNull()
            if (last is Trace && last.tucked == tucked) {
                groups[groups.lastIndex] = last.copy(parts = last.parts + part)
            } else {
                groups.add(Trace(part.partId, listOf(part), tucked))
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
