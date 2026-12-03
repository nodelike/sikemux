package com.nodelike.sikemux.chat.transcript

import com.nodelike.sikemux.core.ChatCapabilities
import com.nodelike.sikemux.core.ChatChange
import com.nodelike.sikemux.core.ChatConnection
import com.nodelike.sikemux.core.ChatDelivery
import com.nodelike.sikemux.core.ChatHead
import com.nodelike.sikemux.core.ChatMessage
import com.nodelike.sikemux.core.ChatPart
import com.nodelike.sikemux.core.ChatRole
import com.nodelike.sikemux.core.ChatView
import com.nodelike.sikemux.core.MdChange
import com.nodelike.sikemux.core.MdElement
import com.nodelike.sikemux.core.MdNode
import com.nodelike.sikemux.core.MdOp
import com.nodelike.sikemux.core.NamedAgent
import com.nodelike.sikemux.core.PartTree
import com.nodelike.sikemux.core.PermissionMode
import com.nodelike.sikemux.core.SentChipKind
import com.nodelike.sikemux.core.TurnPhase
import com.nodelike.sikemux.core.TurnState
import com.nodelike.sikemux.core.TurnWait
import com.nodelike.sikemux.core.TurnWaitKind
import com.nodelike.sikemux.core.WireJson
import com.nodelike.sikemux.core.WorkFold
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.builtins.ListSerializer
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertNotNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import uniffi.sikemux_mobile.ChatMark

class FeedTest {
    private class MemoryKeptStore : KeptChatStore {
        var record: KeptChatRecord? = null

        override suspend fun load(): KeptChatRecord? = record

        override fun save(record: KeptChatRecord) {
            this.record = record
        }

        override suspend fun clear() {
            this.record = null
        }
    }

    private fun head(
        running: Boolean = false,
        title: String? = "Chat",
    ): ChatHead =
        ChatHead(
            title = title,
            connection = ChatConnection.READY,
            running = running,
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

    private fun encodeChanges(changes: List<ChatChange>): String =
        WireJson.encodeToString(ListSerializer(ChatChange.serializer()), changes)

    @Test
    fun `applies incremental row, part, streaming text with MdChange, drop, and subagent rows`() {
        val startView = ChatView(head = head(running = true), rows = emptyList())
        var rows = ChatRows.fromView(startView)

        val userRow =
            ChatMessage(
                id = "m1",
                role = ChatRole.USER,
                parts = listOf(ChatPart.Text(id = "p1", text = "Build phase 4A")),
                sentAt = 1_000L,
            )
        val assistantRow =
            ChatMessage(
                id = "m2",
                role = ChatRole.ASSISTANT,
                parts = listOf(ChatPart.Text(id = "p2", text = "")),
            )
        val (afterRows, touched1) =
            rows.apply(listOf(ChatChange.Row(row = userRow), ChatChange.Row(row = assistantRow)))
        rows = afterRows
        assertEquals(2, rows.messages.size)
        assertEquals(setOf("m1", "m2"), touched1.rows)

        val mdElement = WireJson.encodeToJsonElement(MdElement.serializer(), MdElement.P(listOf(MdNode.Text("Done!"))))
        val mdOp = MdOp.List(p = emptyList(), at = 0L, c = listOf(mdElement))
        val (afterText, _) =
            rows.apply(
                listOf(
                    ChatChange.Text(
                        row = "m2",
                        part = "p2",
                        text = "Done!",
                        md = MdChange(o = listOf(mdOp), n = 5L),
                    ),
                ),
            )
        rows = afterText
        val part2 = rows.messages[1].parts[0] as ChatPart.Text
        assertEquals("Done!", part2.text)
        assertNotNull(part2.md)
        assertEquals("Done!", FindText.shown(part2.md!!.blocks))

        val subRow =
            ChatMessage(
                id = "s1",
                role = ChatRole.ASSISTANT,
                parts = listOf(ChatPart.Text(id = "sp1", text = "Subagent working")),
            )
        val (afterSub, _) = rows.apply(listOf(ChatChange.Row(row = subRow, `in` = "sub-1")))
        rows = afterSub
        assertEquals(1, rows.subagentRows["sub-1"]?.size)

        val (afterDrop, _) = rows.apply(listOf(ChatChange.Drop(from = "m2")))
        assertEquals(listOf("m1"), afterDrop.messages.map { it.id })
    }

    @Test
    fun `dedups seqs, triggers resync on gap, accepts follows head, and roundtrips KeptChat SWR`() =
        runBlocking {
            val store = MemoryKeptStore()
            val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
            try {
                val feed =
                    Feed(
                        store = store,
                        scope = scope,
                        mainDispatcher = Dispatchers.Unconfined,
                        defaultDispatcher = Dispatchers.Unconfined,
                        coalesceMs = 0L,
                    )
                var fellBehindReset: Boolean? = null
                feed.onFellBehind = { fellBehindReset = it }

                feed.open(ChatView(head = head(), rows = emptyList()), ChatMark(feed = "f1", seq = 10uL))
                val msg =
                    ChatMessage(
                        id = "m1",
                        role = ChatRole.USER,
                        parts = listOf(ChatPart.Text(id = "p1", text = "hi")),
                    )
                val rowJson = encodeChanges(listOf(ChatChange.Row(row = msg)))
                feed.take(
                    listOf(
                        ChatDelivery(agentId = "a1", seq = 9uL, changesJson = rowJson),
                        ChatDelivery(agentId = "a1", seq = 10uL, changesJson = rowJson),
                    ),
                )
                assertTrue(feed.chat.messages.isEmpty())

                feed.take(listOf(ChatDelivery(agentId = "a1", seq = 11uL, changesJson = rowJson)))
                assertEquals(1, feed.chat.messages.size)
                assertEquals(11uL, feed.mark?.seq)

                // A seq jump with matching Head.follows bridges safely without falling behind
                val followsHead =
                    ChatChange.Head(
                        set = JsonObject(mapOf("title" to JsonPrimitive("Updated"))),
                        follows = 11L,
                    )
                val followsJson = encodeChanges(listOf(followsHead))
                feed.take(listOf(ChatDelivery(agentId = "a1", seq = 15uL, changesJson = followsJson)))
                assertEquals(null, fellBehindReset)
                assertEquals("Updated", feed.chat.head.title)
                assertEquals(15uL, feed.mark?.seq)

                // A seq jump without follows signals fell behind (resync without wiping mark)
                val dropJson = encodeChanges(listOf(ChatChange.Drop(from = "m1")))
                feed.take(listOf(ChatDelivery(agentId = "a1", seq = 20uL, changesJson = dropJson)))
                assertEquals(false, fellBehindReset)

                feed.keep()
                assertNotNull(store.record)

                val feed2 =
                    Feed(
                        store = store,
                        scope = scope,
                        mainDispatcher = Dispatchers.Unconfined,
                        defaultDispatcher = Dispatchers.Unconfined,
                        coalesceMs = 0L,
                    )
                assertTrue(feed2.restore())
                assertEquals("Updated", feed2.chat.head.title)
                assertEquals(15uL, feed2.mark?.seq)
            } finally {
                scope.cancel()
            }
        }

    @Test
    fun `resolves @agent pills longest-first, respects word boundaries, and handles image pills`() {
        val crew =
            TranscriptCrew(
                listOf(
                    NamedAgentInfo(
                        id = "a-chief",
                        written = "@Chief",
                        chief = true,
                        provider = "claude",
                        project = "p1",
                    ),
                    NamedAgentInfo(
                        id = "a-otter",
                        written = "@Otter",
                        chief = false,
                        provider = "codex",
                        project = "p1",
                    ),
                    NamedAgentInfo(
                        id = "a-otter-pro",
                        written = "@Otter-Pro",
                        chief = false,
                        provider = "gemini",
                        project = "p2",
                    ),
                ),
            ).writtenBy("a-chief")

        val parts = crew.split("Ask @Otter-Pro and @Otter, not @Otterbox or @Chief.")
        val matched = parts.mapNotNull { it.agent?.id }
        assertEquals(listOf("a-otter-pro", "a-otter", "a-chief"), matched)

        val extended = crew.naming(listOf(NamedAgent(agentId = "a-closed", name = "Ghost", cli = "claude")))
        assertEquals("a-closed", extended.split("Ping @Ghost now").firstNotNullOf { it.agent?.id })

        assertEquals("Image 1" to null, PillWords.words(SentChipKind.IMAGE, "Image #1"))
        assertEquals("@Otter" to null, PillWords.words(SentChipKind.AGENT, "Otter"))
        assertEquals("a123", PillWords.agentId("sikemux://agent/a123"))
    }

    @Test
    fun `computes ShownRows work fold visibility and FindText highlight ranges`() {
        val fold =
            WorkFold(
                id = "m1",
                last = "m1",
                from = 1L,
                took = 4_000L,
                calls = 2L,
                thought = true,
                shown = listOf(1L),
            )
        val msg =
            ChatMessage(
                id = "m1",
                role = ChatRole.ASSISTANT,
                parts =
                    listOf(
                        ChatPart.Thought(id = "t1", text = "Thinking"),
                        ChatPart.Text(
                            id = "p1",
                            text = "Found **alpha** and alpha",
                            md =
                                PartTree(
                                    blocks =
                                        listOf(
                                            MdElement.P(
                                                listOf(
                                                    MdNode.Text("Found "),
                                                    MdNode.Element(MdElement.Strong(listOf(MdNode.Text("alpha")))),
                                                    MdNode.Text(" and alpha"),
                                                ),
                                            ),
                                        ),
                                    n = 25L,
                                ),
                        ),
                    ),
                fold = fold,
            )
        val rows = ChatRows.fromView(ChatView(head = head(), rows = listOf(msg)))
        val collapsed = ShownRows.buildEntries(rows, isOpen = { _, def -> def })
        assertEquals(1, collapsed.size)
        assertFalse(collapsed[0].look.workOpen)
        assertEquals(listOf(1), collapsed[0].look.kept)
        assertEquals("m1", collapsed[0].look.summary?.id)

        val expanded =
            ShownRows.buildEntries(
                rows = rows,
                isOpen = { key, def -> if (key == FoldKeys.work("m1")) true else def },
            )
        assertTrue(expanded[0].look.workOpen)
        assertEquals(null, expanded[0].look.kept)

        val textPart = msg.parts[1] as ChatPart.Text
        val finding =
            Finding(
                byPart = mapOf("p1" to listOf(FindRange(6, 11), FindRange(16, 21))),
                currentPart = "p1",
                currentRange = FindRange(16, 21),
            )
        val mapped = finding.typedRanges(textPart)
        assertEquals(2, mapped.size)
        assertEquals("alpha", textPart.text.substring(mapped[0].first.start, mapped[0].first.end))
        assertFalse(mapped[0].second)
        assertEquals("alpha", textPart.text.substring(mapped[1].first.start, mapped[1].first.end))
        assertTrue(mapped[1].second)
    }

    @Test
    fun `mergeHead clears running on TurnPhase WAITING even with null setup or bad sibling field`() {
        val start = ChatRows.fromView(ChatView(head = head(running = true), rows = emptyList()))
        assertTrue(start.running)

        val waitingTurn =
            TurnState(
                state = TurnPhase.WAITING,
                since = 2_000L,
                wait =
                    TurnWait(
                        kind = TurnWaitKind.AGENT,
                        what = "Marik",
                        startedAt = 2_000L,
                        agent = "agent-marik",
                        agents = listOf("agent-marik", "agent-hakkai"),
                    ),
            )
        val waitingJson = WireJson.encodeToJsonElement(TurnState.serializer(), waitingTurn)
        val afterNullSetup =
            start.mergeHead(
                JsonObject(
                    mapOf(
                        "running" to JsonPrimitive(false),
                        "activity" to JsonNull,
                        "setup" to JsonNull,
                        "turn" to waitingJson,
                    ),
                ),
            )
        assertFalse(afterNullSetup.running)
        assertEquals(TurnPhase.WAITING, afterNullSetup.head.turn?.state)
        assertEquals(JsonNull, afterNullSetup.head.setup)

        val afterBadField =
            start.mergeHead(
                JsonObject(
                    mapOf(
                        "running" to JsonPrimitive(false),
                        "commands" to JsonPrimitive("not-a-list"),
                        "turn" to waitingJson,
                    ),
                ),
            )
        assertFalse(afterBadField.running)
        assertEquals(TurnPhase.WAITING, afterBadField.head.turn?.state)

        val next = afterBadField.mergeHead(JsonObject(mapOf("title" to JsonPrimitive("Still healthy"))))
        assertFalse(next.running)
        assertEquals("Still healthy", next.head.title)
    }
}
