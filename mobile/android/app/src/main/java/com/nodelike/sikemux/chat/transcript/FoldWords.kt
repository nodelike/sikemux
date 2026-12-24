package com.nodelike.sikemux.chat.transcript

import com.nodelike.sikemux.core.WorkDid
import com.nodelike.sikemux.core.WorkFold
import com.nodelike.sikemux.core.WorkKind

internal object FoldWords {
    // What a settled line says, the whole of it first; each one after says less, for a column with less room.
    fun steps(fold: WorkFold): List<String> {
        val stretch = fold.stretch
        val lead = lead(fold)
        val wakes = stretch?.wakes?.size?.takeIf { it > 0 }
        val messages = stretch?.messages?.takeIf { it > 0L }?.let { ChatWords.counted(it.toInt(), "message") }
        val done = if (stretch == null) Done.of(fold.did, fold.calls) else Done.of(stretch.did, stretch.calls)
        val longWakes = wakes?.let { ChatWords.counted(it, "background wake") }
        val shortWakes = wakes?.let { ChatWords.counted(it, "wake") }
        return listOf(
            listOf(lead, longWakes, done.whole, messages),
            listOf(lead, longWakes, done.named, messages),
            listOf(lead, longWakes, done.first, messages),
            listOf(lead, shortWakes, done.first, messages),
            listOf(lead, shortWakes, done.first),
            listOf(lead, shortWakes),
        ).map { it.filterNotNull().joinToString(" · ") }.distinct()
    }

    private fun lead(fold: WorkFold): String {
        val stretch = fold.stretch
        val took = if (stretch == null) fold.took else stretch.took
        val word =
            when {
                fold.stopped == true -> "Stopped"
                stretch == null && fold.thought -> "Thought"
                else -> "Worked"
            }
        if (took == null || took < SHORTEST_TIME_MS) return word
        val spent = ChatWords.duration(took.toDouble())
        return if (fold.stopped == true) "$word after $spent" else "$word for $spent"
    }

    private data class Done(
        val whole: String?,
        val named: String?,
        val first: String?,
    ) {
        companion object {
            fun of(
                did: List<WorkDid>?,
                calls: Long,
            ): Done {
                val counts = did.orEmpty().filter { it.count > 0L }
                val phrases = counts.mapNotNull(::phrase)
                if (phrases.isEmpty()) {
                    val total = counts.sumOf { it.count }.takeIf { it > 0L } ?: calls
                    val said = total.takeIf { it > 0L }?.let { ChatWords.calls(it.toInt()) }
                    return Done(said, said, said)
                }
                val named = phrases.take(2).joinToString(", ")
                val told = counts.filter { it.kind != WorkKind.OTHER }.take(2).sumOf { it.count }
                val more = counts.sumOf { it.count } - told
                return Done(if (more > 0L) "$named, $more more" else named, named, phrases.first())
            }
        }
    }

    private fun phrase(did: WorkDid): String? {
        val count = did.count.toInt()
        return when (did.kind) {
            WorkKind.EDITED -> "edited ${ChatWords.counted(count, "file")}"
            WorkKind.RAN -> "ran ${ChatWords.counted(count, "command")}"
            WorkKind.READ -> "read ${ChatWords.counted(count, "file")}"
            WorkKind.SEARCHED -> if (count == 1) "1 search" else "$count searches"
            WorkKind.BROWSED -> ChatWords.counted(count, "browser step")
            WorkKind.FETCHED -> "fetched ${ChatWords.counted(count, "page")}"
            WorkKind.MESSAGED -> "sent ${ChatWords.counted(count, "message")}"
            WorkKind.OTHER -> null
        }
    }
}
