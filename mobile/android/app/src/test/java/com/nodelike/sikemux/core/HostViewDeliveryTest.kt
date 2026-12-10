package com.nodelike.sikemux.core

import com.nodelike.sikemux.asks.chatOpenCalls
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.runBlocking
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import uniffi.sikemux_mobile.CoreEvent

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
}
