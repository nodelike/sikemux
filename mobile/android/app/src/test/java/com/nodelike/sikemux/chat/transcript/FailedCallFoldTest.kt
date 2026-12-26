package com.nodelike.sikemux.chat.transcript

import com.nodelike.sikemux.core.ChatDetail
import com.nodelike.sikemux.core.ChatHead
import com.nodelike.sikemux.core.ChatMessage
import com.nodelike.sikemux.core.ChatPart
import com.nodelike.sikemux.core.ToolStatus
import com.nodelike.sikemux.core.WireJson
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.decodeFromJsonElement
import kotlinx.serialization.json.jsonObject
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
