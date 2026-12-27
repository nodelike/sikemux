package com.nodelike.sikemux.chat.transcript

import com.nodelike.sikemux.core.ChatCapabilities
import com.nodelike.sikemux.core.ChatChange
import com.nodelike.sikemux.core.ChatConnection
import com.nodelike.sikemux.core.ChatHead
import com.nodelike.sikemux.core.ChatMessage
import com.nodelike.sikemux.core.ChatPage
import com.nodelike.sikemux.core.ChatPart
import com.nodelike.sikemux.core.ChatRole
import com.nodelike.sikemux.core.ChatView
import com.nodelike.sikemux.core.PermissionMode
import com.nodelike.sikemux.core.RowMeta
import com.nodelike.sikemux.core.WireJson
import com.nodelike.sikemux.core.WorkFold
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertNotEquals
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import uniffi.sikemux_mobile.ChatMark
import uniffi.sikemux_mobile.ConnectionInterface
import java.lang.reflect.Proxy

class TranscriptHangRegressionTest {
    private class MemoryKeptStore : KeptChatStore {
        override suspend fun load(): KeptChatRecord? = null

        override fun save(record: KeptChatRecord) = Unit

        override suspend fun clear() = Unit
    }

    private fun testHead(): ChatHead =
        ChatHead(
            title = "Chat",
            connection = ChatConnection.READY,
            running = false,
            turned = false,
            permissionMode = PermissionMode.AUTO,
            commands = emptyList(),
            setup = JsonObject(emptyMap()),
            capabilities = ChatCapabilities(),
            permissions = emptyList(),
            queued = emptyList(),
            tasks = emptyList(),
            runningSubagents = emptyList(),
            earlierLost = false,
        )

    private fun entry(
        id: String,
        text: String,
    ): ShownRowEntry =
        ShownRowEntry(
            message =
                ChatMessage(
                    id = id,
                    role = ChatRole.ASSISTANT,
                    parts = listOf(ChatPart.Text(id = "part-$id", text = text)),
                ),
            look = RowLook(),
        )

    private fun fakeConnection(onChatHistory: (before: Long) -> String): ConnectionInterface =
        Proxy.newProxyInstance(
            ConnectionInterface::class.java.classLoader,
            arrayOf(ConnectionInterface::class.java),
        ) { _, method, args ->
            when {
                method.name.startsWith("chatHistory") -> {
                    val before = (args[2] as Number).toLong()
                    onChatHistory(before)
                }
                method.name == "isOpen" -> true
                else -> error("Unexpected ConnectionInterface call: ${method.name}")
            }
        } as ConnectionInterface

    @Test
    fun `pageBack stops paging when host returns a non-advancing olderBefore cursor`() =
        runBlocking {
            val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
            try {
                val feed =
                    Feed(
                        store = MemoryKeptStore(),
                        scope = scope,
                        mainDispatcher = Dispatchers.Unconfined,
                        defaultDispatcher = Dispatchers.Unconfined,
                        coalesceMs = 0L,
                    )
                val initialMsg =
                    ChatMessage(
                        id = "m20",
                        role = ChatRole.ASSISTANT,
                        parts = listOf(ChatPart.Text(id = "p20", text = "Latest")),
                    )
                feed.open(
                    ChatView(head = testHead(), rows = listOf(initialMsg), olderBefore = 20L),
                    ChatMark(feed = "f1", seq = 1uL),
                )

                var calls = 0
                val conn =
                    fakeConnection { before ->
                        calls += 1
                        WireJson.encodeToString(
                            ChatPage.serializer(),
                            ChatPage(rows = emptyList(), olderBefore = before),
                        )
                    }

                val loaded = feed.pageBack(conn, "agent-1")
                assertFalse(loaded, "Non-advancing empty page must not claim progress")
                assertNull(feed.chat.olderBefore, "Non-advancing cursor must be cleared so paging terminates")
                assertEquals(1, calls)
            } finally {
                scope.cancel()
            }
        }

    @Test
    fun `shouldAutoLoadEarlier never fires on initial open or short quiet viewport`() {
        // Opening a chat at index 0 with autoFollow=true must never auto-page.
        assertFalse(
            shouldAutoLoadEarlier(
                autoFollow = true,
                userScrolledAway = false,
                isNearTop = true,
                canScroll = true,
                hasEarlier = true,
            ),
        )
        // A Quiet-mode transcript that fits on screen cannot auto-page even if autoFollow is cleared.
        assertFalse(
            shouldAutoLoadEarlier(
                autoFollow = false,
                userScrolledAway = true,
                isNearTop = true,
                canScroll = false,
                hasEarlier = true,
            ),
        )
        // Manually tapping "Load earlier" without scrolling up must not chain automatic pages.
        assertFalse(
            shouldAutoLoadEarlier(
                autoFollow = false,
                userScrolledAway = false,
                isNearTop = true,
                canScroll = true,
                hasEarlier = true,
            ),
        )
        // Only scrolling up away from bottom in an overflowing list arms auto-paging.
        assertTrue(
            shouldAutoLoadEarlier(
                autoFollow = false,
                userScrolledAway = true,
                isNearTop = true,
                canScroll = true,
                hasEarlier = true,
            ),
        )
    }

    @Test
    fun `transcriptTailFollowKey ignores prepended earlier pages and tracks tail updates`() {
        val tail = entry("m20", "Latest reply")
        val beforePrepend = transcriptTailFollowKey(listOf(tail), running = false)
        val afterPrepend = transcriptTailFollowKey(listOf(entry("m1", "Older"), tail), running = false)
        assertEquals(beforePrepend, afterPrepend)

        val streamingUpdate = transcriptTailFollowKey(listOf(entry("m20", "Latest reply more")), running = true)
        assertNotEquals(beforePrepend, streamingUpdate)

        val newTail = transcriptTailFollowKey(listOf(tail, entry("m21", "Next")), running = false)
        assertNotEquals(beforePrepend, newTail)
    }

    @Test
    fun `ChatRows apply handles multi-row batches and direct ChatChange Set patching`() {
        val initialMessages =
            (1..200).map { i ->
                ChatMessage(
                    id = "m$i",
                    role = ChatRole.ASSISTANT,
                    promptId = "p$i",
                    parts = listOf(ChatPart.Text(id = "part-$i", text = "Body $i")),
                )
            }
        val base = ChatRows.fromView(ChatView(head = testHead(), rows = initialMessages))

        val workFold =
            WorkFold(
                id = "fold-1",
                last = "m100",
                from = 1L,
                shown = listOf(1L),
                calls = 3L,
                thought = false,
            )
        val foldPatch =
            buildJsonObject {
                put("fold", WireJson.encodeToJsonElement(WorkFold.serializer(), workFold))
                put("meta", WireJson.encodeToJsonElement(RowMeta.serializer(), RowMeta(from = "neon", took = 120L)))
                put("endedAt", JsonPrimitive(999L))
                put("promptId", JsonNull)
            }
        val changes =
            buildList {
                add(ChatChange.Set(row = "m100", set = foldPatch))
                add(
                    ChatChange.Text(
                        row = "m200",
                        part = "part-200",
                        text = " appended",
                    ),
                )
                for (i in 201..250) {
                    add(
                        ChatChange.Row(
                            row =
                                ChatMessage(
                                    id = "m$i",
                                    role = ChatRole.ASSISTANT,
                                    parts = listOf(ChatPart.Text(id = "part-$i", text = "New $i")),
                                ),
                        ),
                    )
                }
            }

        val (updated, touched) = base.apply(changes)
        assertEquals(250, updated.messages.size)
        val patched = updated.messages[99]
        assertEquals("fold-1", patched.fold?.id)
        assertEquals(3L, patched.fold?.calls)
        assertEquals("neon", patched.meta?.from)
        assertEquals(999L, patched.endedAt)
        assertNull(patched.promptId)
        assertEquals("Body 100", (patched.parts.single() as ChatPart.Text).text)
        assertEquals("Body 200 appended", (updated.messages[199].parts.single() as ChatPart.Text).text)
        assertTrue("m100" in touched.rows)
        assertTrue("m250" in touched.rows)
        assertTrue(updated.stretchIds.isEmpty())
    }
}
