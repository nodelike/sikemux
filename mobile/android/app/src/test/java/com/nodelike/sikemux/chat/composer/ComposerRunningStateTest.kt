package com.nodelike.sikemux.chat.composer

import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.snapshots.Snapshot
import com.nodelike.sikemux.core.ChatCapabilities
import com.nodelike.sikemux.core.ChatConnection
import com.nodelike.sikemux.core.ChatHead
import com.nodelike.sikemux.core.PermissionMode
import com.nodelike.sikemux.core.SubagentCard
import com.nodelike.sikemux.core.SubagentState
import com.nodelike.sikemux.core.TurnPhase
import com.nodelike.sikemux.core.TurnState
import com.nodelike.sikemux.core.TurnWait
import com.nodelike.sikemux.core.TurnWaitKind
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.serialization.json.JsonObject
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import org.junit.jupiter.api.io.TempDir
import java.io.File

class ComposerRunningStateTest {
    @TempDir
    lateinit var folder: File

    private fun chatHead(
        running: Boolean,
        turn: TurnState? = null,
        runningSubagents: List<SubagentCard> = emptyList(),
    ): ChatHead =
        ChatHead(
            connection = ChatConnection.READY,
            running = running,
            turned = true,
            permissionMode = PermissionMode.AUTO,
            commands = emptyList(),
            capabilities = ChatCapabilities(),
            setup = JsonObject(emptyMap()),
            permissions = emptyList(),
            tasks = emptyList(),
            runningSubagents = runningSubagents,
            queued = emptyList(),
            earlierLost = false,
            turn = turn,
        )

    private fun waitingOnSubagentsTurn(): TurnState =
        TurnState(
            state = TurnPhase.WAITING,
            since = 10_000L,
            wait =
                TurnWait(
                    kind = TurnWaitKind.AGENT,
                    what = "Marik",
                    startedAt = 10_000L,
                    agent = "agent-marik",
                    agents =
                        listOf(
                            "agent-marik",
                            "agent-hakkai",
                            "agent-3",
                            "agent-4",
                            "agent-5",
                            "agent-6",
                        ),
                ),
        )

    @Test
    fun `waiting on subagents shows send button and notifies Compose snapshot observers`() {
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
        try {
            val runningHead =
                chatHead(
                    running = true,
                    turn = TurnState(state = TurnPhase.WORKING, since = 1_000L),
                )
            val state =
                mutableStateOf<ComposerChatState?>(
                    ComposerChatState(head = runningHead, attached = true, busy = true),
                )
            val draft =
                ComposerDraft(
                    core = "core",
                    agentId = "chief",
                    scope = scope,
                    store = DraftStore(folder),
                    held = { state.value?.head?.draft },
                    live = { null },
                )
            val outbox =
                Outbox(
                    core = "core",
                    agentId = "chief",
                    scope = scope,
                    store = OutboxStore(folder),
                    link = { null },
                    chat = { OutboxChat(emptySet(), emptyList(), state.value?.busy == true) },
                )
            val session =
                ComposerSession(
                    core = "core",
                    agentId = "chief",
                    scope = scope,
                    draft = draft,
                    outbox = outbox,
                    connection = { null },
                    state = state,
                    onSideChat = {},
                )

            val readObjects = mutableSetOf<Any>()
            val stopWhileWorking =
                Snapshot.observe(readObserver = { readObjects.add(it) }) {
                    session.showsStop(sendable = false)
                }
            assertTrue(stopWhileWorking)
            assertFalse(session.showsStop(sendable = true))
            assertTrue(state in readObjects)

            var invalidated = false
            val handle =
                Snapshot.registerApplyObserver { changed, _ ->
                    if (changed.any { it in readObjects }) invalidated = true
                }
            try {
                val waitingHead =
                    chatHead(
                        running = false,
                        turn = waitingOnSubagentsTurn(),
                        runningSubagents =
                            listOf(
                                SubagentCard(
                                    sessionId = "sub-1",
                                    name = "Marik",
                                    task = "Fix mobile bug",
                                    state = SubagentState.RUNNING,
                                    calls = 1L,
                                ),
                            ),
                    )
                Snapshot.withMutableSnapshot {
                    state.value = ComposerChatState(head = waitingHead, attached = true, busy = false)
                }
            } finally {
                handle.dispose()
            }

            assertTrue(invalidated)
            assertFalse(session.showsStop(sendable = false))
            assertFalse(session.showsStop(sendable = true))
        } finally {
            scope.cancel()
        }
    }
}
