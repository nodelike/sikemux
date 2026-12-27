package com.nodelike.sikemux.chat.transcript

import com.nodelike.sikemux.core.ChatDetail
import com.nodelike.sikemux.core.ChatHead
import com.nodelike.sikemux.core.ChatMessage
import com.nodelike.sikemux.core.ChatPart
import com.nodelike.sikemux.core.ChatRole
import com.nodelike.sikemux.core.ToolStatus
import com.nodelike.sikemux.core.WireJson
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.decodeFromJsonElement
import kotlinx.serialization.json.jsonObject
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import java.io.File

/**
 * A failed call used to be drawn above a shut fold in Quiet. This folds a turn the core recorded, whose
 * `pnpm test src/auth` failed, once settled and once as if it were still running.
 */
class FailedCallFoldTest {
    private val settled = recorded("login-fix")

    @Test
    fun aSettledTurnKeepsItsFailedCallInsideTheShutFold() {
        assertTrue(settled.messages.any { it.fold != null && it.parts.any(::failed) }, "no failed call to fold")
        val shut = drawn(settled) { _, _ -> false }
        assertTrue(shut.isNotEmpty(), "the turn still shows its reply")
        assertFalse(shut.any(::failed), "the failed call leaked out of the shut fold")
    }

    @Test
    fun anOpenedTurnShowsItsFailedCall() {
        assertTrue(drawn(settled) { _, _ -> true }.any(::failed))
    }

    @Test
    fun aRunningTurnKeepsItsFailedCallUnderItsLine() {
        val running =
            settled.copy(
                head = settled.head.copy(running = true),
                messages = settled.messages.map { it.copy(fold = null) },
            )
        assertFalse(drawn(running) { _, _ -> false }.any(::failed), "the failed call leaked out of the running turn")
    }

    /** A shut `Thinking · 1m 23s` line used to leave the message sent to an agent under it. */
    @Test
    fun aRunningTurnShowsOnlyItsLatestThoughtUnderItsShutLine() {
        val rows = runningWithMessageAndFailure()
        val shut = line(rows, open = false)
        val entries = ShownRows.buildEntries(rows, { _, _ -> false }, ChatDetail.QUIET, shut)
        val agents = entries.filter { it.message.role == ChatRole.ASSISTANT }
        assertEquals(listOf(shut), agents.map { it.look.liveLine }, "the turn is its line alone")
        assertTrue(agents.all { it.look.hidden }, "work leaked out from under the shut line")
        val thought = work(rows).filterIsInstance<ChatPart.Thought>().last().text
        val peek = shut.peek ?: error("the shut line lost its thought")
        assertTrue(peek.endsWith("…"))
        assertTrue(thought.substringAfter(". ").startsWith(peek.removeSuffix("…")), "stuck on the first sentence")
    }

    /** The preview used to hold a thought's opening words for as long as the thought grew. */
    @Test
    fun thePreviewFollowsEachFinishedSentenceOnce() {
        val text =
            "Hmm. The button is cut off. **Finding the width**\n\n1. Look in `src/auth`, e.g. the form. Then fix it"
        assertEquals(
            listOf("Hmm. The button is cut off.", "Finding the width", "1. Look in src/auth, e.g. the form."),
            steps(emptyList(), text),
        )
    }

    @Test
    fun aNewThoughtTakesOverOnceItHasAWholeSentence() {
        val earlier = thought().copy(text = "An earlier thought ended here")
        assertEquals(
            listOf(earlier.text, "The next one is written."),
            steps(listOf(earlier), "The next one is written. Now"),
        )
    }

    private fun thought(): ChatPart.Thought =
        work(
            recorded("signup-check"),
        ).filterIsInstance<ChatPart.Thought>().first()

    // Every line the preview steps through as `text` streams in, letter by letter, after `earlier`.
    private fun steps(
        earlier: List<ChatPart>,
        text: String,
    ): List<String> {
        val rows = recorded("signup-check")
        val steps = mutableListOf<String>()
        for (count in 1..text.length) {
            val parts = earlier + thought().copy(text = text.take(count))
            val messages = rows.messages.map { if (it.role == ChatRole.ASSISTANT) it.copy(parts = parts) else it }
            val peek = line(rows.copy(messages = messages), open = false).peek ?: continue
            if (steps.isNotEmpty() && ThoughtSentences.same(steps.last(), peek)) steps.removeAt(steps.lastIndex)
            steps += peek
        }
        return steps
    }

    @Test
    fun anOpenedRunningTurnShowsAllItsWorkOnTheRail() {
        val rows = runningWithMessageAndFailure()
        val entry =
            ShownRows.buildEntries(rows, { _, _ -> false }, ChatDetail.QUIET, line(rows, open = true))
                .single { it.message.role == ChatRole.ASSISTANT }
        val shown = entry.message.shownParts(entry.look.kept)
        assertFalse(entry.look.hidden)
        assertEquals(work(rows), shown)
        assertEquals(shown.map { it.partId }.toSet(), entry.message.tuckedParts(entry.look.underLine))
    }

    private fun line(
        rows: ChatRows,
        open: Boolean,
    ): LiveLine = ChatDetailFolding.liveLine(rows, ChatDetail.QUIET, null, 0, open) ?: error("no line over the work")

    private fun work(rows: ChatRows): List<ChatPart> =
        rows.messages.filter { it.role == ChatRole.ASSISTANT }.flatMap { it.parts }

    // A recorded turn still at work, with a thought and a message to @Kuro, whose first call is made to fail.
    private fun runningWithMessageAndFailure(): ChatRows {
        val live = recorded("signup-check")
        val call = work(live).filterIsInstance<ChatPart.Tool>().first { it.sent == null }
        val broken = call.copy(tool = call.tool.copy(status = ToolStatus.FAILED))
        val messages = live.messages.map { row -> row.copy(parts = row.parts.map { if (it == call) broken else it }) }
        val rows = live.copy(messages = messages)
        assertTrue(rows.head.running)
        assertTrue(work(rows).any { it is ChatPart.Tool && it.sent != null }, "no message to fold")
        assertTrue(work(rows).any(::failed), "no failed call to fold")
        return rows
    }

    private fun drawn(
        rows: ChatRows,
        isOpen: (String, Boolean) -> Boolean,
    ): List<ChatPart> =
        ShownRows.buildEntries(rows, isOpen, ChatDetail.QUIET)
            .filterNot { it.look.hidden }
            .flatMap { it.message.shownParts(it.look.kept) }

    private fun failed(part: ChatPart): Boolean =
        part is ChatPart.Tool && (part.failure != null || part.tool.status == ToolStatus.FAILED)

    private fun recorded(name: String): ChatRows {
        val path = "mobile/showcase/recorded/$name.json"
        val file =
            generateSequence(File("").absoluteFile) { it.parentFile }
                .map { it.resolve(path) }
                .firstOrNull(File::isFile) ?: error("$path is not above ${File("").absolutePath}")
        val chat = WireJson.parseToJsonElement(file.readText()).jsonObject
        val head = chat.getValue("head") as JsonObject
        return ChatRows(
            headFields = head,
            head = WireJson.decodeFromJsonElement<ChatHead>(head),
            messages = WireJson.decodeFromJsonElement<List<ChatMessage>>(chat.getValue("rows")),
            subagentRows = emptyMap(),
        )
    }
}
