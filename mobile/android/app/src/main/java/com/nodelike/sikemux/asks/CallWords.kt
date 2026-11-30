package com.nodelike.sikemux.asks

import com.nodelike.sikemux.core.CallKind
import com.nodelike.sikemux.core.PersonCall

object CallWords {
    const val TAB_TITLE = "Asks"
    const val NOTHING_WAITS = "Nothing waits on you."
    const val PICK = "pick"
    const val AGAINST_IT = "Against it:"
    const val ABOUT = "about"
    const val ADD_NOTE = "Add a note…"
    const val SECRET_FIELD = "Type or paste it…"
    const val GO_WITH_THIS = "Go with this"
    const val OPEN_CHAT = "Open chat"
    const val NEXT_ASK = "Next ask"
    const val WHY_IT_CAME_UP = "Why it came up"
    const val WHAT_RUNS = "What runs"
    const val CONNECTING = "Connecting…"
    const val DONE = "Done"
    const val SEEN = "Seen"
    const val WHY_NOT_DOING = "Say why you're not doing it…"
    const val BACK = "Back"
    const val SEND = "Send"
    const val NOT_CONNECTED = "The host is not connected."

    const val DONE_ID = "done"
    const val NOT_DOING_ID = "notDoing"
    const val SEEN_ID = "seen"

    fun headline(call: PersonCall): String = call.headline?.takeIf { it.isNotEmpty() } ?: call.question

    fun pageTitle(call: PersonCall): String = call.title?.trim()?.takeIf { it.isNotEmpty() } ?: "@${call.asker.name}"

    fun desk(call: PersonCall): String = call.shownIn?.firstOrNull() ?: call.asker.agentId

    fun kept(name: String): String = "Kept private: @$name reads it, and it never shows in the chat."

    fun composerHint(
        call: PersonCall,
        chosen: List<String>,
    ): String =
        when {
            call.secret == true -> if (chosen.isEmpty()) SECRET_FIELD else ADD_NOTE
            NOT_DOING_ID in chosen -> WHY_NOT_DOING
            call.options.isEmpty() || call.kind == CallKind.LOOK -> "Answer in your own words…"
            chosen.isEmpty() -> "Pick one above, or answer in your own words…"
            call.kind == CallKind.PRODUCTION -> "Add a note, then tap Go…"
            else -> ADD_NOTE
        }

    fun questionLines(call: PersonCall): Pair<String, List<String>> {
        val lines = call.question.lines().map { it.trim() }.filter { it.isNotEmpty() }
        val title = call.title
        if ((call.kind == CallKind.DO || call.kind == CallKind.LOOK) && title != null) return title to lines
        val first = lines.firstOrNull().orEmpty().replace(HEADING_MARK, "")
        return first to lines.drop(1)
    }

    fun hidden(text: String): String {
        val lineCount = text.removeSuffix("\n").split("\n").size
        val characters = if (text.length == 1) "1 character hidden" else "${text.length} characters hidden"
        return if (lineCount > 1) "$lineCount lines, $characters" else characters
    }

    fun age(
        atMs: Long,
        nowMs: Long,
    ): String {
        val seconds = ((nowMs - atMs) / MS_PER_SECOND).coerceAtLeast(0)
        return when {
            seconds < MINUTE -> "now"
            seconds < HOUR -> "${seconds / MINUTE}m"
            seconds < DAY -> "${seconds / HOUR}h"
            seconds < MONTH -> "${seconds / DAY}d"
            seconds < YEAR -> "${seconds / MONTH}mo"
            else -> "${seconds / YEAR}y"
        }
    }

    private val HEADING_MARK = Regex("^#{1,6}\\s+")
    private const val MS_PER_SECOND = 1_000L
    private const val MINUTE = 60L
    private const val HOUR = 3_600L
    private const val DAY = 86_400L
    private const val MONTH = 2_592_000L
    private const val YEAR = 31_536_000L
}
