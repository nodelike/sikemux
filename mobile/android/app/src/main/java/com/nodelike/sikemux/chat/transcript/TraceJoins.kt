package com.nodelike.sikemux.chat.transcript

import com.nodelike.sikemux.core.ChatMessage
import com.nodelike.sikemux.core.ChatPart
import com.nodelike.sikemux.core.ChatRole

// Joins the rail of a turn's work from each row into the next, and from the line it folds behind.
internal fun MutableList<ShownRowEntry>.joinRails() {
    for (index in indices) {
        val entry = this[index]
        val look = entry.look
        if (look.summary != null || look.liveLine != null) {
            // An opened stretch's own trace stands between the line and what the row says.
            val stretched = look.workOpen && look.summary?.stretch != null
            this[index] = entry.copy(look = look.copy(railFromAbove = !stretched))
        } else if (index > 0 && look.team == null && joins(this[index - 1], entry)) {
            val above = this[index - 1]
            this[index - 1] = above.copy(look = above.look.copy(railBelow = true))
            this[index] = entry.copy(look = look.copy(railFromAbove = true))
        }
    }
}

private fun joins(
    above: ShownRowEntry,
    below: ShownRowEntry,
): Boolean = sameTurn(above.message, below.message) && above.endsTraced(last = true) && below.endsTraced(last = false)

private fun sameTurn(
    above: ChatMessage,
    below: ChatMessage,
): Boolean =
    above.role == ChatRole.ASSISTANT && below.role == ChatRole.ASSISTANT &&
        above.meta == null && below.opensTurn == null &&
        above.fold?.id == below.fold?.id && above.team?.id == below.team?.id

// Whether the first or last thing a row draws is a line of its trace.
private fun ShownRowEntry.endsTraced(last: Boolean): Boolean {
    if (look.hidden || !message.letters.isNullOrEmpty()) return false
    val drawn = message.shownParts(look.kept).filter { partHasVisibleContent(it, null) }
    val part = (if (last) drawn.lastOrNull() else drawn.firstOrNull()) ?: return false
    return PartGroup.of(listOf(part), message.apartParts(), message.tuckedParts(look.underLine))
        .firstOrNull() is PartGroup.Trace
}

internal fun ChatMessage.shownParts(kept: List<Int>?): List<ChatPart> =
    if (kept == null) parts else parts.filterIndexed { index, _ -> index in kept }

// The parts a closed turn's reply draws apart from its calls, as the messages it sent are.
internal fun ChatMessage.apartParts(): Set<String> {
    val shown = fold?.takeIf { team == null }?.shown?.mapTo(HashSet()) { it.toInt() } ?: return emptySet()
    return parts.filterIndexed { index, _ -> index in shown }.mapTo(HashSet()) { it.partId }
}

// The parts of a row that hang off its work's line where the line is open: what it would fold.
internal fun ChatMessage.tuckedParts(underLine: Boolean): Set<String> {
    if (!underLine) return emptySet()
    val shown = fold?.shown?.mapTo(HashSet()) { it.toInt() }
    return parts
        .filterIndexed { index, part ->
            if (shown == null) ChatDetailFolding.partTuckedWhileLive(part) else index !in shown
        }
        .mapTo(HashSet()) { it.partId }
}
