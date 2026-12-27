package com.nodelike.sikemux.chat.transcript

// Reads the sentence a shut running line previews out of a thought that is still being written.
internal object ThoughtSentences {
    private const val TAIL_CHARS = 1200
    private const val LEAST_LETTERS = 12
    private const val MOST_CHARS = 88
    private const val ENDS = ".!?。！？"
    private const val CLOSERS = "\"'”’)]"
    private val wideEnd = Regex("[。！？]")
    private val space = Regex("\\s+")

    class Latest(val done: String?, val writing: String?)

    // The last whole sentence or line near the end of a thought, and the one still being written. A few words alone
    // ("Hmm.", "1.") join what follows them.
    fun latest(
        thought: String,
        ended: Boolean,
    ): Latest {
        var done: String? = null
        var sentence = ""

        fun finish() {
            if (sentence.count(Char::isLetterOrDigit) < LEAST_LETTERS) return
            done = sentence
            sentence = ""
        }
        val lines = thought.takeLast(TAIL_CHARS).replace(wideEnd, "$0 ").lines()
        lines.forEachIndexed { index, line ->
            val plain = ChatDetailFolding.plainThought(line).trimStart('#', '-', '*', '>', ' ', '\t')
            for (word in plain.split(space).filter(String::isNotEmpty)) {
                val end = sentence.lastOrNull { it !in CLOSERS }
                if (end != null && end in ENDS && !word.first().isLowerCase()) finish()
                sentence = if (sentence.isEmpty()) word else "$sentence $word"
            }
            if (index < lines.lastIndex || ended) finish()
        }
        return Latest(done, sentence.ifEmpty { null })
    }

    fun clipped(words: String): String =
        if (words.length <= MOST_CHARS) words else words.take(MOST_CHARS - 1).trimEnd() + "…"

    // Whether `next` is the same sentence as `shown` with more of it written.
    fun same(
        shown: String,
        next: String,
    ): Boolean = next.startsWith(shown.removeSuffix("…"))
}
