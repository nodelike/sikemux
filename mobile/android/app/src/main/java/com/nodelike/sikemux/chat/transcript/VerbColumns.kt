package com.nodelike.sikemux.chat.transcript

import com.nodelike.sikemux.core.ChatMessage
import com.nodelike.sikemux.core.ChatPart
import com.nodelike.sikemux.core.ChatRole

internal const val VERB_CHARS_MIN = 4
private const val VERB_CHARS_MAX = 10

internal fun verbChars(longest: Int): Int = longest.coerceIn(VERB_CHARS_MIN, VERB_CHARS_MAX)

// How wide the verbs of each row's trace stand: as the longest among the rows that fold together, so they share
// one column.
internal fun verbColumns(messages: List<ChatMessage>): IntArray {
    val chars = IntArray(messages.size) { VERB_CHARS_MIN }
    var at = 0
    while (at < messages.size) {
        var end = at
        var longest = 0
        while (end < messages.size && messages[end].tracesWith(messages[at])) {
            longest = maxOf(longest, longestVerb(messages[end]))
            end += 1
        }
        end = maxOf(end, at + 1)
        chars.fill(verbChars(longest), at, end)
        at = end
    }
    return chars
}

private fun longestVerb(message: ChatMessage): Int =
    message.parts.maxOfOrNull { if (it is ChatPart.Tool) ChatWords.toolKind(it.tool).length else 0 } ?: 0

private fun ChatMessage.tracesWith(first: ChatMessage): Boolean =
    role == ChatRole.ASSISTANT && letters.isNullOrEmpty() && fold?.id == first.fold?.id
