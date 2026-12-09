package com.nodelike.sikemux.asks

import com.nodelike.sikemux.core.CallPage
import com.nodelike.sikemux.core.PersonCall

object CallWords {
    const val TAB_TITLE = "Asks"
    const val ARTIFACT = "Artifact"
    const val IN_ARTIFACTS = "In Artifacts"
    const val NOTHING_WAITS = "Nothing waits on you."
    const val PICK = "pick"
    const val AGAINST_IT = "Against it:"
    const val ABOUT = "about"
    const val ADD_NOTE = "Add a note…"
    const val GO_WITH_THIS = "Go with this"
    const val OPEN_CHAT = "Open chat"
    const val NEXT_ASK = "Next ask"
    const val WHY_IT_CAME_UP = "Why it came up"
    const val WHAT_RUNS = "What runs"
    const val CONNECTING = "Connecting…"
    const val BACK = "Back"
    const val SEND = "Send"
    const val NOT_CONNECTED = "The host is not connected."
    const val FILES_NEED_CHOICE_OR_WORDS = "Pick a choice or write a line to go with the files."
    const val FILES_NEED_WORDS = "Write a line to go with the files."

    fun waiting(count: Int): String = "$count asks"

    fun newest(question: String): String = "Newest: $question"

    fun title(call: PersonCall): String =
        call.title
            ?.let(::stripCallMarkdown)
            ?.takeIf { it.isNotEmpty() }
            ?: headline(call)

    fun headline(call: PersonCall): String =
        call.headline
            ?.let(::stripCallMarkdown)
            ?.takeIf { it.isNotEmpty() }
            ?: stripCallMarkdown(call.question)

    fun hasAskerAgent(call: PersonCall): Boolean = call.asker.agentId.isNotBlank()

    fun askerName(call: PersonCall): String {
        val fromPerson = call.fromPerson?.name?.trim().orEmpty()
        if (!hasAskerAgent(call) && fromPerson.isNotEmpty()) return fromPerson
        return call.asker.name.trim()
    }

    fun askerLabel(call: PersonCall): String {
        val name = askerName(call)
        if (name.isEmpty()) return ""
        if (!hasAskerAgent(call)) return name
        return if (name.startsWith("@")) name else "@$name"
    }

    fun pageTitle(call: PersonCall): String = call.title?.trim()?.takeIf { it.isNotEmpty() } ?: askerLabel(call)

    fun desk(call: PersonCall): String = call.shownIn?.firstOrNull() ?: call.asker.agentId

    fun pages(call: PersonCall): List<CallPage> {
        val all =
            buildList {
                call.page?.let(::add)
                call.morePages?.let(::addAll)
            }
        return all.filter { it.id.isNotBlank() }.distinctBy { it.id }
    }

    fun artifactTitle(page: CallPage): String = page.title.trim().ifEmpty { ARTIFACT }

    fun artifactSubtitle(call: PersonCall): String {
        val owner = call.about ?: call.asker
        if (owner.agentId.isBlank()) {
            val who = (call.fromPerson?.name ?: owner.name).trim()
            return if (who.isEmpty()) IN_ARTIFACTS else "Shared by $who"
        }
        val name = owner.name.trim()
        if (name.isEmpty()) return IN_ARTIFACTS
        val handle = if (name.startsWith("@")) name else "@$name"
        return "$handle's artifact"
    }

    fun composerHint(
        call: PersonCall,
        chosen: List<String>,
    ): String =
        when {
            call.options.isEmpty() -> "Answer in your own words…"
            chosen.isEmpty() -> "Pick one above, or answer in your own words…"
            else -> ADD_NOTE
        }

    fun questionLines(call: PersonCall): Pair<String, List<String>> {
        val lines = call.question.lines().map { it.trim() }.filter { it.isNotEmpty() }
        val first = lines.firstOrNull().orEmpty().replace(HEADING_MARK, "")
        return first to lines.drop(1)
    }

    private val HEADING_MARK = Regex("^#{1,6}\\s+")
}
