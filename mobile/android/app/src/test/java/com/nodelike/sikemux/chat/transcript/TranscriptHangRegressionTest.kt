package com.nodelike.sikemux.chat.transcript

import com.nodelike.sikemux.core.ChatCapabilities
import com.nodelike.sikemux.core.ChatConnection
import com.nodelike.sikemux.core.ChatHead
import com.nodelike.sikemux.core.ChatMessage
import com.nodelike.sikemux.core.ChatPage
import com.nodelike.sikemux.core.ChatPart
import com.nodelike.sikemux.core.ChatRole
import com.nodelike.sikemux.core.ChatView
import com.nodelike.sikemux.core.PermissionMode
import com.nodelike.sikemux.core.WireJson
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.JsonObject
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
}
