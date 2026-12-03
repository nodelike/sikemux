package com.nodelike.sikemux.chat.composer

import androidx.compose.runtime.Immutable
import com.nodelike.sikemux.core.ChatContext
import com.nodelike.sikemux.core.DraftToken
import com.nodelike.sikemux.core.TrackedKind
import com.nodelike.sikemux.core.URIS

// A chip the draft holds over the text it wrote: `agent:<id>`, `file:<path>`, `folder:<path>`, `earlier:<cli>/<session>`,
// `tracked:<kind>:<number>:<url>`, `skill:<name>` or `image:<attachment>`. Places count UTF-16 units, as the field does.
@Immutable
data class TextToken(
    val start: Int,
    val end: Int,
    val id: String,
    val label: String? = null,
)

enum class Trigger(val mark: Char) {
    Agents('@'),
    Issues('#'),
    Pulls('!'),
    Files('+'),
    Skills('$'),
    ;

    companion object {
        fun of(mark: Char): Trigger? = entries.firstOrNull { it.mark == mark }
    }
}

// A word that asks for something to name, and where it starts.
data class Typed(
    val trigger: Trigger,
    val start: Int,
    val needle: String,
)

// What a message's chips send besides its words.
data class Named(
    val paths: List<String> = emptyList(),
    val context: List<ChatContext> = emptyList(),
)

data class Edited(
    val text: String,
    val tokens: List<TextToken>,
)

object Mentions {
    const val AGENT = "agent:"
    const val FILE = "file:"
    const val FOLDER = "folder:"
    const val EARLIER = "earlier:"
    const val TRACKED = "tracked:"
    const val SKILL = "skill:"
    const val IMAGE = "image:"

    private val typedPattern = Regex("(^|\\s)([@+#!$])(\\S*)$")

    fun trackedId(
        kind: TrackedKind,
        number: Long,
        url: String,
    ): String = "$TRACKED${kind.wire}:$number:$url"

    // The word at the end of `draft` that asks for something to name, unless it is a chip already.
    fun typed(
        draft: String,
        tokens: List<TextToken>,
    ): Typed? {
        val found = typedPattern.find(draft) ?: return null
        val mark = found.groups[2] ?: return null
        val start = mark.range.first
        if (tokens.any { it.start == start }) return null
        val trigger = Trigger.of(mark.value[0]) ?: return null
        return Typed(trigger, start, found.groups[3]?.value.orEmpty())
    }

    // `after` as an edit of `before` keeps the chips before or after the change, moved with it, and drops those it
    // cuts into. Taking text out of a chip takes the whole chip out, as the Mac's draft does.
    fun edit(
        before: String,
        after: String,
        tokens: List<TextToken>,
    ): Edited {
        var start = 0
        while (start < before.length && start < after.length && before[start] == after[start]) start++
        var tail = 0
        while (tail < before.length - start &&
            tail < after.length - start &&
            before[before.length - 1 - tail] == after[after.length - 1 - tail]
        ) {
            tail++
        }
        var removedEnd = before.length - tail
        if (start == removedEnd) {
            val shifted = insertionStartBeforeToken(before, after, start, tokens)
            start = shifted
            removedEnd = shifted
        }
        var text = after
        val cut = tokens.filter { it.end > start && it.start < removedEnd }
        if (cut.isNotEmpty() && after.length - tail == start) {
            start = minOf(start, cut.minOf { it.start })
            removedEnd = maxOf(removedEnd, cut.maxOf { it.end })
            text = before.substring(0, start) + before.substring(removedEnd)
        }
        val moved = text.length - before.length
        val kept =
            tokens.mapNotNull { token ->
                when {
                    token.end <= start -> token
                    token.start >= removedEnd -> token.copy(start = token.start + moved, end = token.end + moved)
                    else -> null
                }
            }
        return Edited(text, kept)
    }

    private fun insertionStartBeforeToken(
        before: String,
        after: String,
        start: Int,
        tokens: List<TextToken>,
    ): Int {
        val inserted = after.length - before.length
        if (inserted <= 0) return start
        val spanned = tokens.firstOrNull { it.start < start && it.end > start } ?: return start
        val intact = after.regionMatches(spanned.start + inserted, before, spanned.start, spanned.end - spanned.start)
        return if (intact) spanned.start else start
    }

    // The chips a draft from the host holds, whose places it counts in UTF-8 bytes; one that no longer fits its text
    // is left out.
    fun tokens(
        text: String,
        kept: List<DraftToken>?,
    ): List<TextToken> {
        if (kept == null) return emptyList()
        val units = utf16Places(text)
        return kept.mapNotNull { token ->
            val start = units[token.start] ?: return@mapNotNull null
            val end = units[token.end] ?: return@mapNotNull null
            if (end > start) TextToken(start, end, token.id, token.label) else null
        }
    }

    fun kept(
        text: String,
        tokens: List<TextToken>,
    ): List<DraftToken> {
        fun bytes(unit: Int): Long =
            text
                .substring(0, unit.coerceAtMost(text.length))
                .toByteArray(Charsets.UTF_8)
                .size
                .toLong()
        return tokens.map { DraftToken(bytes(it.start), bytes(it.end), it.id, it.label) }
    }

    // By UTF-8 byte offset, the UTF-16 place of each character boundary in `text`.
    private fun utf16Places(text: String): Map<Long, Int> {
        val places = hashMapOf(0L to 0)
        var bytes = 0L
        var at = 0
        while (at < text.length) {
            val point = text.codePointAt(at)
            bytes += utf8Length(point)
            at += Character.charCount(point)
            places[bytes] = at
        }
        return places
    }

    private fun utf8Length(point: Int): Int =
        when {
            point < 0x80 -> 1
            point < 0x800 -> 2
            point < 0x10000 -> 3
            else -> 4
        }

    // What the chips in `text` send besides its words: the files they name, and the agents, chats and issues for the
    // host to read.
    fun outgoing(
        text: String,
        tokens: List<TextToken>,
        tracked: Map<String, ChatContext>,
    ): Named {
        val paths = mutableListOf<String>()
        val context = mutableListOf<ChatContext>()

        fun add(item: ChatContext) {
            if (context.none { it.uri == item.uri }) context.add(item)
        }
        for (token in tokens) {
            val written = text.substring(token.start.coerceAtMost(text.length), token.end.coerceAtMost(text.length))
            val id = token.id
            val path =
                when {
                    id.startsWith(FILE) -> id.removePrefix(FILE)
                    id.startsWith(FOLDER) -> id.removePrefix(FOLDER)
                    else -> null
                }
            val item = tracked[id]
            when {
                item != null -> add(item)
                path != null -> if (path !in paths) paths.add(path)
                id.startsWith(AGENT) -> add(ChatContext(URIS.AGENT_URI + id.removePrefix(AGENT), written, ""))
                id.startsWith(EARLIER) -> add(ChatContext(URIS.EARLIER_URI + id.removePrefix(EARLIER), written, ""))
                id.startsWith(SKILL) -> add(ChatContext(URIS.SKILL_URI + id.removePrefix(SKILL), written, ""))
            }
        }
        return Named(paths, context)
    }
}

// A draft that keeps its pictures' tags only in its words, as a new chat's does: `[Image #n]` names attachment n.
object ImageTags {
    private val pattern = Regex("\\[Image #(\\d+)]")

    // `text` with `[Image #n]` written at `caret` for each of `numbers`, spaced from the words around it.
    fun written(
        text: String,
        caret: Int?,
        numbers: List<Int>,
    ): String {
        if (numbers.isEmpty()) return text
        val at = (caret ?: text.length).coerceIn(0, text.length)
        val before = text.substring(0, at)
        val after = text.substring(at)
        val lead = if (before.lastOrNull()?.isWhitespace() != false) "" else " "
        val trail = if (after.firstOrNull()?.isWhitespace() == true) "" else " "
        return before + lead + numbers.joinToString(" ") { "[Image #$it]" } + trail + after
    }

    // `text` without the tag of attachment `removed`, the later ones counted down so they still name theirs.
    fun removing(
        removed: Int,
        text: String,
    ): String =
        pattern.replace(text) { match ->
            val number = match.groupValues[1].toIntOrNull() ?: 0
            when {
                number == removed -> ""
                number > removed -> "[Image #${number - 1}]"
                else -> match.value
            }
        }

    // The tags in `text` that name one of the `count` attachments, as chips to draw.
    fun tokens(
        text: String,
        count: Int,
    ): List<TextToken> =
        pattern.findAll(text).mapNotNull { match ->
            val number = match.groupValues[1].toIntOrNull() ?: 0
            if (number !in 1..count) return@mapNotNull null
            TextToken(match.range.first, match.range.last + 1, "${Mentions.IMAGE}$number", "Image $number")
        }.toList()
}
