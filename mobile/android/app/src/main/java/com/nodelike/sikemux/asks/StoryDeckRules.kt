package com.nodelike.sikemux.asks

import androidx.compose.runtime.Immutable
import com.nodelike.sikemux.core.CallEvidence
import com.nodelike.sikemux.core.CallOption
import com.nodelike.sikemux.core.PersonCall

@Immutable
data class DeckDecisionRecord(
    val id: String,
    val core: String,
    val call: PersonCall,
    val summary: String,
    val snoozed: Boolean = false,
    val undoable: Boolean = false,
)

@Immutable
data class StoryDeckQuestion(
    val heading: String?,
    val body: String?,
    val inlinePick: String?,
    val inlineAgainst: String?,
    val extraLines: List<String>,
)

/** What an ask says between its question and its choices. */
@Immutable
data class StoryDeckContext(
    val lines: List<String>,
    val against: List<String>,
) {
    val isEmpty: Boolean get() = lines.isEmpty() && against.isEmpty()
}

object StoryDeckRules {
    const val UNDO_WINDOW_MS = 3_000L

    fun answersWithUndo(call: PersonCall): Boolean = call.tab == null && call.place == null

    fun shortLabel(option: CallOption): String {
        val raw = option.label.trim()
        return if (raw.length <= 24) raw else "${raw.take(22).trimEnd()}…"
    }

    fun pickOption(call: PersonCall): CallOption? = call.pick?.let { id -> call.options.firstOrNull { it.id == id } }

    fun primaryOption(
        call: PersonCall,
        explicitChoice: List<String>,
    ): CallOption? {
        val chosen = explicitChoice.firstOrNull()?.let { id -> call.options.firstOrNull { it.id == id } }
        return chosen ?: pickOption(call) ?: call.options.firstOrNull()
    }

    fun primaryActionLabel(
        call: PersonCall,
        explicitChoice: List<String>,
    ): String {
        val option = primaryOption(call, explicitChoice)
        val short = option?.let(::shortLabel)
        return if (short != null) "Go with $short" else CallWords.GO_WITH_THIS
    }

    fun composerHint(call: PersonCall): String = "Answer @${call.asker.name.removePrefix("@")}, or ask in chat…"

    /** The evidence whose picture stands in for an artifact at the top of the card. */
    fun leadEvidence(call: PersonCall): CallEvidence? {
        val pictured = call.options.any { !it.picture.isNullOrBlank() }
        if (pictured || CallWords.pages(call).isNotEmpty()) return null
        return call.evidence.orEmpty().firstOrNull { !it.picture.isNullOrBlank() }
    }

    /** What led to the ask and the case against it. A host that leaves these in the question has them read out of it. */
    fun context(
        call: PersonCall,
        parsed: StoryDeckQuestion,
    ): StoryDeckContext {
        val lead = leadEvidence(call)
        val lines =
            buildList {
                if (parsed.heading != null) parsed.body?.let(::add)
                addAll(parsed.extraLines)
                if (!pickReasonSitsUnderChoice(call)) parsed.inlinePick?.let(::add)
                call.context?.let(::add)
                call.brief?.let { addAll(listOf(it.tried, it.shows, it.cannotUndo)) }
                call.evidence.orEmpty().filter { it.what != lead?.what }.forEach { add(it.what) }
            }
        return StoryDeckContext(
            lines = paragraphs(lines),
            against = paragraphs(listOfNotNull(parsed.inlineAgainst, call.against)),
        )
    }

    /** The line under a choice: its own, else the reason the question gave for the pick. */
    fun detail(
        option: CallOption,
        call: PersonCall,
        parsed: StoryDeckQuestion,
    ): String? {
        val own = paragraphs(listOfNotNull(option.detail))
        if (own.isNotEmpty()) return own.joinToString("\n")
        val why = parsed.inlinePick?.takeIf { call.pick == option.id && pickReasonSitsUnderChoice(call) }
        return why?.let { paragraphs(listOf(it)).joinToString("\n") }?.takeIf { it.isNotEmpty() }
    }

    /** The question's own reason for the pick goes under the picked choice only when that choice has no line of its own. */
    private fun pickReasonSitsUnderChoice(call: PersonCall): Boolean {
        val picked = pickOption(call) ?: return false
        return paragraphs(listOfNotNull(picked.detail)).isEmpty()
    }

    private fun paragraphs(blocks: List<String>): List<String> =
        blocks.flatMap { it.lines() }.map { it.trim() }.filter { it.isNotEmpty() }.distinct()

    private val headingPrefix = Regex("^#{1,6}\\s+")
    private val inlinePickPrefix =
        Regex(
            "^(?:\\*{1,2}|#{1,6}\\s*)?(?:why this pick|pick|why|recommendation)" +
                "\\s*[:.\\-—–]\\s*(?:\\*{1,2}\\s*)?",
            RegexOption.IGNORE_CASE,
        )
    private val inlineAgainstPrefix =
        Regex(
            "^(?:\\*{1,2}|#{1,6}\\s*)?(?:strongest point against|against it|against|tradeoff|risk)" +
                "\\s*[:.\\-—–]\\s*(?:\\*{1,2}\\s*)?",
            RegexOption.IGNORE_CASE,
        )

    fun parseQuestion(call: PersonCall): StoryDeckQuestion {
        val rawLines = call.question.lines().map { it.trim() }.filter { it.isNotEmpty() }
        val pickLines = mutableListOf<String>()
        val againstLines = mutableListOf<String>()
        val mainLines = mutableListOf<String>()

        for (line in rawLines) {
            val pickMatch = inlinePickPrefix.find(line)
            val againstMatch = inlineAgainstPrefix.find(line)
            when {
                pickMatch != null -> {
                    val rest = line.substring(pickMatch.range.last + 1).trim().removeSurrounding("**")
                    if (rest.isNotEmpty()) pickLines += rest
                }
                againstMatch != null -> {
                    val rest = line.substring(againstMatch.range.last + 1).trim().removeSurrounding("**")
                    if (rest.isNotEmpty()) againstLines += rest
                }
                else -> mainLines += line.replace(headingPrefix, "")
            }
        }

        val explicitTitle =
            call.title?.trim()?.takeIf { it.isNotEmpty() }
                ?: call.headline?.trim()?.takeIf { it.isNotEmpty() }
        val (heading, body, extraLines) = splitHeadingAndBody(explicitTitle, mainLines)

        return StoryDeckQuestion(
            heading = heading,
            body = body,
            inlinePick = pickLines.joinToString("\n").takeIf { it.isNotBlank() },
            inlineAgainst = againstLines.joinToString("\n").takeIf { it.isNotBlank() },
            extraLines = extraLines,
        )
    }

    private fun splitHeadingAndBody(
        explicitTitle: String?,
        mainLines: List<String>,
    ): Triple<String?, String?, List<String>> {
        val first = mainLines.firstOrNull()
        if (explicitTitle != null) {
            val sameAsTitle =
                first != null &&
                    stripCallMarkdown(first).equals(stripCallMarkdown(explicitTitle), ignoreCase = true)
            return if (sameAsTitle) {
                Triple(explicitTitle, mainLines.getOrNull(1), mainLines.drop(2))
            } else {
                Triple(explicitTitle, first, mainLines.drop(1))
            }
        }
        if (first == null) return Triple(null, null, emptyList())
        val plainLen = stripCallMarkdown(first).length
        val splitAt = firstSentenceEnd(first)
        return when {
            plainLen <= SHORT_HEADING_MAX_CHARS && splitAt == null ->
                Triple(first, mainLines.getOrNull(1), mainLines.drop(2))
            splitAt != null -> {
                val head = first.substring(0, splitAt).trimEnd()
                val rest = first.substring(splitAt).trim()
                if (rest.isEmpty()) {
                    Triple(head, mainLines.getOrNull(1), mainLines.drop(2))
                } else {
                    Triple(head, rest, mainLines.drop(1))
                }
            }
            else -> Triple(null, first, mainLines.drop(1))
        }
    }

    fun optionLetter(index: Int): Char = 'A' + index % 26

    private fun firstSentenceEnd(line: String): Int? {
        var inCode = false
        for (i in line.indices) {
            val ch = line[i]
            if (ch == '`') {
                inCode = !inCode
            } else if (!inCode && ch in SENTENCE_ENDERS && hasNextSentence(line, i + 1)) {
                return i + 1
            }
        }
        return null
    }

    private fun hasNextSentence(
        line: String,
        afterIndex: Int,
    ): Boolean {
        val after = line.substring(afterIndex)
        val next = after.trimStart()
        if (after.length == next.length || next.isEmpty()) return false
        val first = next[0]
        return (!first.isLowerCase() && first.isLetterOrDigit()) || first in SENTENCE_OPENERS
    }

    private const val SENTENCE_ENDERS = ".?!"
    private const val SENTENCE_OPENERS = "*`@["
    private const val SHORT_HEADING_MAX_CHARS = 85
}
