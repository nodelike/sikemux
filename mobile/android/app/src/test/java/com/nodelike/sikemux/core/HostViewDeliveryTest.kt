package com.nodelike.sikemux.core

import com.nodelike.sikemux.asks.chatOpenCalls
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import kotlinx.serialization.builtins.ListSerializer
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertNotNull
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import uniffi.sikemux_mobile.CoreEvent
import java.util.UUID

class HostViewDeliveryTest {
    private val world = ShowcaseWorld.defaultMultiHost()
    private val core = ShowcaseWorld.STUDIO_CORE

    private fun baseView(): DeviceView = WireJson.decodeFromString<DeviceView>(world.viewFor(core))

    private fun openCall(
        id: String,
        title: String,
        agentId: String,
        state: CallState = CallState.OPEN,
        snoozedUntil: Long? = null,
    ): PersonCall =
        PersonCall(
            id = id,
            project = "/work/sikemux",
            title = title,
            asker = CallAsker(agentId = agentId, name = "Chief", cli = "antigravity", chief = true),
            shownIn = listOf(agentId),
            question = title,
            options = emptyList(),
            canHandBack = false,
            raisedAt = 10_000L,
            state = state,
            snoozedUntil = snoozedUntil,
        )

    @Test
    fun `fresh view prunes answered and snoozed asks from hydrated cache`() =
        runBlocking {
            val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
            val chief = "agent-chief"
            val now = 2_000_000L
            try {
                val staleCached =
                    baseView().copy(
                        calls =
                            listOf(
                                openCall("q-signpath", "SignPath follow-up email", chief),
                                openCall("q-picker", "Model & effort picker", chief),
                            ),
                    )
                val fresh =
                    staleCached.copy(
                        calls =
                            listOf(
                                openCall("q-signpath", "SignPath follow-up email", chief, state = CallState.ANSWERED),
                                openCall("q-picker", "Model & effort picker", chief, snoozedUntil = now + 3_600_000L),
                            ),
                    )
                val live =
                    HostLive(
                        core = core,
                        scope = scope,
                        coordinator = null,
                        mainDispatcher = Dispatchers.Unconfined,
                        defaultDispatcher = Dispatchers.Unconfined,
                        clockMs = { now },
                        initialPhase = HostPhase.Online,
                        initialQuiet = false,
                    )
                val listener =
                    HostEventListener(
                        scope = scope,
                        mainDispatcher = Dispatchers.Unconfined,
                        defaultDispatcher = Dispatchers.Unconfined,
                        onDeliver = live::deliver,
                        onClosed = {},
                    )
                live.currentListener = listener
                live.hydrateCachedView(staleCached)
                assertEquals(
                    listOf("q-signpath", "q-picker"),
                    chatOpenCalls(live.currentSnapshot.view, chief, nowMs = now).map { it.id },
                )

                listener.events(listOf(CoreEvent.View(WireJson.encodeToString(DeviceView.serializer(), fresh))))

                assertTrue(chatOpenCalls(live.currentSnapshot.view, chief, nowMs = now).isEmpty())
                live.close()
            } finally {
                scope.cancel()
            }
        }

    @Test
    fun `undecodable device view clears stale cached asks and marks host outdated`() =
        runBlocking {
            val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
            val chief = "agent-chief"
            try {
                val staleCached =
                    baseView().copy(
                        calls = listOf(openCall("q-signpath", "SignPath follow-up email", chief)),
                    )
                val live =
                    HostLive(
                        core = core,
                        scope = scope,
                        coordinator = null,
                        mainDispatcher = Dispatchers.Unconfined,
                        defaultDispatcher = Dispatchers.Unconfined,
                        clockMs = { 2_000_000L },
                        initialPhase = HostPhase.Online,
                        initialQuiet = false,
                    )
                val listener =
                    HostEventListener(
                        scope = scope,
                        mainDispatcher = Dispatchers.Unconfined,
                        defaultDispatcher = Dispatchers.Unconfined,
                        onDeliver = live::deliver,
                        onClosed = {},
                    )
                live.currentListener = listener
                live.hydrateCachedView(staleCached)
                assertEquals(1, chatOpenCalls(live.currentSnapshot.view, chief, nowMs = 2_000_000L).size)

                listener.events(listOf(CoreEvent.View("""{"broken":true}""")))

                assertNull(live.currentSnapshot.view)
                assertEquals(HostBlocked.Outdated(OutdatedSide.Phone), live.currentSnapshot.blocked)
                live.close()
            } finally {
                scope.cancel()
            }
        }

    @Test
    fun `chat-only delivery does not re-emit HostSnapshot`() =
        runBlocking {
            val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
            try {
                val live =
                    HostLive(
                        core = core,
                        scope = scope,
                        coordinator = null,
                        mainDispatcher = Dispatchers.Unconfined,
                        defaultDispatcher = Dispatchers.Unconfined,
                        clockMs = { 2_000_000L },
                        initialPhase = HostPhase.Online,
                        initialQuiet = false,
                    )
                val listener =
                    HostEventListener(
                        scope = scope,
                        mainDispatcher = Dispatchers.Unconfined,
                        defaultDispatcher = Dispatchers.Unconfined,
                        onDeliver = live::deliver,
                        onClosed = {},
                    )
                live.currentListener = listener
                live.hydrateCachedView(baseView())

                val before = live.currentSnapshot
                val delivered = mutableListOf<ChatDelivery>()
                val listenerId = UUID.randomUUID()
                live.chatListeners[listenerId] = { delivered.addAll(it) }

                val chatJson =
                    WireJson.encodeToString(
                        ListSerializer(ChatChange.serializer()),
                        listOf(ChatChange.Text(row = "r1", part = "p1", text = "hi")),
                    )
                listener.events(
                    listOf(
                        CoreEvent.Chat(
                            agentId = "agent-chief",
                            seq = 1uL,
                            changesJson = chatJson,
                        ),
                    ),
                )

                assertEquals(1, delivered.size)
                assertNotNull(delivered.single().decodedChanges)
                assertFalse(delivered.single().decodeFailed)
                assertTrue(live.currentSnapshot === before, "Chat-only batch must not emit a new HostSnapshot")
                live.chatListeners.remove(listenerId)
                live.close()
            } finally {
                scope.cancel()
            }
        }

    @Test
    fun `HostEventListener preserves FIFO chat order across slow view batches`() =
        runBlocking {
            val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
            try {
                val seqs = mutableListOf<ULong>()
                val done = CompletableDeferred<Unit>()
                val listener =
                    HostEventListener(
                        scope = scope,
                        mainDispatcher = Dispatchers.Default,
                        defaultDispatcher = Dispatchers.Default,
                        onDeliver = { _, chats, _, _, _ ->
                            synchronized(seqs) {
                                chats.forEach { delivery ->
                                    assertNotNull(delivery.decodedChanges)
                                    seqs.add(delivery.seq)
                                }
                                if (seqs.size == 4) done.complete(Unit)
                            }
                        },
                        onClosed = {},
                    )
                val viewJson = WireJson.encodeToString(DeviceView.serializer(), baseView())
                val chatJson =
                    WireJson.encodeToString(
                        ListSerializer(ChatChange.serializer()),
                        listOf(ChatChange.Text(row = "r1", part = "p1", text = "x")),
                    )

                listener.events(
                    listOf(
                        CoreEvent.Chat("agent-chief", 1uL, chatJson),
                        CoreEvent.View(viewJson),
                    ),
                )
                listener.events(listOf(CoreEvent.Chat("agent-chief", 2uL, chatJson)))
                listener.events(
                    listOf(
                        CoreEvent.Chat("agent-chief", 3uL, chatJson),
                        CoreEvent.View(viewJson),
                    ),
                )
                listener.events(listOf(CoreEvent.Chat("agent-chief", 4uL, chatJson)))

                withTimeout(5_000L) { done.await() }
                assertEquals(listOf(1uL, 2uL, 3uL, 4uL), synchronized(seqs) { seqs.toList() })
            } finally {
                scope.cancel()
            }
        }
}
