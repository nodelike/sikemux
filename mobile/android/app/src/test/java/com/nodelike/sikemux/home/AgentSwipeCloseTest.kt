package com.nodelike.sikemux.home

import com.nodelike.sikemux.core.AgentGroup
import com.nodelike.sikemux.core.AgentShown
import com.nodelike.sikemux.core.AgentStatus
import com.nodelike.sikemux.core.Backdrop
import com.nodelike.sikemux.core.ChatInfo
import com.nodelike.sikemux.core.ChatState
import com.nodelike.sikemux.core.DeviceAccess
import com.nodelike.sikemux.core.DeviceView
import com.nodelike.sikemux.core.FaceStyle
import com.nodelike.sikemux.core.HostPhase
import com.nodelike.sikemux.core.HostSnapshot
import com.nodelike.sikemux.core.Inbox
import com.nodelike.sikemux.core.Layout
import com.nodelike.sikemux.core.PairedDevice
import com.nodelike.sikemux.core.PermissionMode
import com.nodelike.sikemux.core.ProjectPlace
import com.nodelike.sikemux.core.RemoteAgent
import com.nodelike.sikemux.core.Workspace
import com.nodelike.sikemux.core.summarizeHostStatus
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertSame
import org.junit.jupiter.api.Test

class AgentSwipeCloseTest {
    @Test
    fun `allows closing non-chief chat and terminal agents on full online hosts`() {
        val host = makeHost(core = "host-1", name = "MacBook Pro", access = DeviceAccess.FULL, online = true)
        val chatEntry =
            UnifiedItem(
                id = "a-1",
                host = host,
                lead = null,
                project = "p-1",
                place = ProjectPlace("sikemux"),
                snoozed = false,
                away = false,
                chiefLed = false,
                agent = makeAgent(agentId = "a-1", name = "Tashigi", title = "Restore tree"),
            )
        val terminalEntry =
            chatEntry.copy(
                id = "a-2",
                agent = makeAgent(agentId = "a-2", name = null, title = "Build server", session = 7L),
            )

        val chatTarget =
            resolveCloseAgentTarget(
                rowKey = "row:a-1",
                entry = chatEntry,
                hostOnline = true,
                remoteHostFull = false,
                remoteHostOnline = false,
                remoteHostName = null,
            )
        assertEquals("host-1", chatTarget?.core)
        assertEquals("a-1", chatTarget?.agentId)
        assertEquals("Close @Tashigi?", chatTarget?.confirmTitle)
        assertEquals("Restore tree stops if running and closes on MacBook Pro.", chatTarget?.confirmBody)

        val terminalTarget =
            resolveCloseAgentTarget(
                rowKey = "row:a-2",
                entry = terminalEntry,
                hostOnline = true,
                remoteHostFull = false,
                remoteHostOnline = false,
                remoteHostName = null,
            )
        assertEquals("Close Build server?", terminalTarget?.confirmTitle)
        assertEquals("Build server stops if running and closes on MacBook Pro.", terminalTarget?.confirmBody)
    }

    @Test
    fun `blocks closing chief rows, watch-only hosts, and offline or stale hosts`() {
        val fullHost = makeHost(core = "host-1", name = "Mac", access = DeviceAccess.FULL, online = true)
        val watchHost = makeHost(core = "host-2", name = "Mac", access = DeviceAccess.WATCH, online = true)
        val staleHost = makeHost(core = "host-3", name = "Mac", access = DeviceAccess.FULL, online = false)

        val chiefEntry =
            makeEntry(
                host = fullHost,
                agent = makeAgent(agentId = "c-1", name = "Chief", title = "@Chief", chief = true),
            )
        val watchEntry =
            makeEntry(
                host = watchHost,
                agent = makeAgent(agentId = "a-1", name = "Zoro", title = "Fix build"),
            )
        val staleEntry =
            makeEntry(
                host = staleHost,
                agent = makeAgent(agentId = "a-2", name = "Luffy", title = "Ship it"),
            )
        val disconnectedEntry =
            makeEntry(
                host = fullHost,
                agent = makeAgent(agentId = "a-3", name = "Sanji", title = "Cook"),
            )

        assertNull(resolveCloseAgentTarget("r1", chiefEntry, true, false, false, null))
        assertNull(resolveCloseAgentTarget("r2", watchEntry, true, false, false, null))
        assertNull(resolveCloseAgentTarget("r3", staleEntry, true, false, false, null))
        assertNull(resolveCloseAgentTarget("r4", disconnectedEntry, false, false, false, null))
    }

    @Test
    fun `resolves remote worker close target only when reachable and paired full online`() {
        val leadHost = makeHost(core = "host-a", name = "Mac A", access = DeviceAccess.FULL, online = true)
        val worker = makeWorker(agentId = "w-1", name = "Nami", title = "Maps", host = "Mac B", hostId = "host-b")
        val entry = makeWorkerEntry(host = leadHost, worker = worker)

        val ok =
            resolveCloseAgentTarget(
                rowKey = "row:w-1",
                entry = entry,
                hostOnline = true,
                remoteHostFull = true,
                remoteHostOnline = true,
                remoteHostName = "Studio B",
            )
        assertEquals("host-b", ok?.core)
        assertEquals("host-a", ok?.displayCore)
        assertEquals("w-1", ok?.agentId)
        assertEquals("Close @Nami?", ok?.confirmTitle)
        assertEquals("Maps stops if running and closes on Studio B.", ok?.confirmBody)

        assertNull(resolveCloseAgentTarget("row:w-1", entry, true, false, true, "Studio B"))
        assertNull(resolveCloseAgentTarget("row:w-1", entry, true, true, false, "Studio B"))
        val unreachable = makeWorkerEntry(leadHost, worker.copy(reachable = false))
        assertNull(resolveCloseAgentTarget("row:w-1", unreachable, true, true, true, "Studio B"))
        val remoteChief = makeWorkerEntry(leadHost, worker.copy(chief = true))
        assertNull(resolveCloseAgentTarget("row:w-1", remoteChief, true, true, true, "Studio B"))
    }

    @Test
    fun `swipe release outcomes and coordinator state transitions behave cleanly`() {
        assertEquals(0f, clampSwipeOffset(40f, maxPullPx = 180f))
        assertEquals(-180f, clampSwipeOffset(-250f, maxPullPx = 180f))

        assertEquals(
            SwipeReleaseOutcome.SnapClosed,
            resolveSwipeRelease(offsetPx = -20f, velocityX = 0f, revealWidthPx = 76f, confirmThresholdPx = 120f),
        )
        assertEquals(
            SwipeReleaseOutcome.RevealAction,
            resolveSwipeRelease(offsetPx = -50f, velocityX = 0f, revealWidthPx = 76f, confirmThresholdPx = 120f),
        )
        assertEquals(
            SwipeReleaseOutcome.ConfirmClose,
            resolveSwipeRelease(offsetPx = -125f, velocityX = 0f, revealWidthPx = 76f, confirmThresholdPx = 120f),
        )
        assertEquals(
            SwipeReleaseOutcome.ConfirmClose,
            resolveSwipeRelease(offsetPx = -60f, velocityX = -1600f, revealWidthPx = 76f, confirmThresholdPx = 120f),
        )

        val target =
            CloseAgentTarget(
                rowKey = "row:a-1",
                core = "host-1",
                displayCore = "host-1",
                agentId = "a-1",
                displayName = "@Tashigi",
                detailLabel = "Restore tree",
                hostName = "Mac",
            )
        val revealedA = SwipeCloseCoordinatorState().onRevealChange("row:a-1", true)
        assertEquals("row:a-1", revealedA.revealedKey)
        val revealedB = revealedA.onRevealChange("row:a-2", true)
        assertEquals("row:a-2", revealedB.revealedKey)
        val confirming = revealedB.onRequestConfirm(target)
        assertEquals(target, confirming.confirming)
        assertEquals("row:a-1", confirming.revealedKey)
        val cancelled = confirming.onCancelConfirm()
        assertNull(cancelled.confirming)
        assertNull(cancelled.revealedKey)
    }

    @Test
    fun `optimistic removeAgentFromView strips matching agent across agents, remoteAgents, and chats`() {
        val view =
            DeviceView(
                workspace =
                    Workspace(
                        projects = emptyList(),
                        launchers = emptyList(),
                        backdrop = Backdrop(false),
                        palette = emptyMap(),
                    ),
                sessions = emptyList(),
                chats = listOf(makeChat("a-1"), makeChat("a-2")),
                attentions = emptyList(),
                recent = emptyList(),
                inbox =
                    Inbox(
                        items = emptyList(),
                        working = 0L,
                        away = false,
                        agentMessages = emptyMap(),
                        remoteAgents = listOf(makeWorker("a-1", "Nami", "Maps", "Mac B", "host-b")),
                        agents = listOf(makeAgent("a-1", "Nami", "Maps"), makeAgent("a-2", "Zoro", "Build")),
                        projects = emptyMap(),
                        needs = emptyMap(),
                    ),
                calls = emptyList(),
                layout = Layout(),
                faceStyle = FaceStyle(on = true, pack = "all", shape = "mixed", motion = true),
            )

        assertSame(view, removeAgentFromView(view, "missing"))
        val updated = removeAgentFromView(view, "a-1")
        assertEquals(listOf("a-2"), updated.inbox.agents.map { it.agentId })
        assertEquals(emptyList<String>(), updated.inbox.remoteAgents.map { it.agentId })
        assertEquals(listOf("a-2"), updated.chats.map { it.agentId })
    }

    private fun makeHost(
        core: String,
        name: String,
        access: DeviceAccess,
        online: Boolean,
    ): UnifiedHostEntry {
        val device = PairedDevice(core = core, access = access, pairedAt = 1L, name = name)
        val view =
            DeviceView(
                workspace =
                    Workspace(
                        projects = emptyList(),
                        launchers = emptyList(),
                        backdrop = Backdrop(false),
                        palette = emptyMap(),
                    ),
                sessions = emptyList(),
                chats = emptyList(),
                attentions = emptyList(),
                recent = emptyList(),
                inbox =
                    Inbox(
                        items = emptyList(),
                        working = 0L,
                        away = false,
                        agentMessages = emptyMap(),
                        remoteAgents = emptyList(),
                        agents = emptyList(),
                        projects = emptyMap(),
                        needs = emptyMap(),
                    ),
                calls = emptyList(),
                layout = Layout(),
                faceStyle = FaceStyle(on = true, pack = "all", shape = "mixed", motion = true),
            )
        val snapshot =
            HostSnapshot(
                core = core,
                phase = if (online) HostPhase.Online else HostPhase.Offline("Offline"),
                view = view,
            )
        return UnifiedHostEntry(
            core = core,
            name = name,
            device = device,
            snapshot = snapshot,
            status = summarizeHostStatus(snapshot, device),
            showOnline = online,
            connecting = false,
        )
    }

    private fun makeEntry(
        host: UnifiedHostEntry,
        agent: AgentShown,
    ): UnifiedItem =
        UnifiedItem(
            id = agent.agentId,
            host = host,
            lead = null,
            project = "p-1",
            place = ProjectPlace("sikemux"),
            snoozed = false,
            away = false,
            chiefLed = false,
            agent = agent,
        )

    private fun makeWorkerEntry(
        host: UnifiedHostEntry,
        worker: RemoteAgent,
    ): UnifiedItem =
        UnifiedItem(
            id = worker.agentId,
            host = host,
            lead = null,
            project = "p-1",
            place = ProjectPlace("sikemux"),
            snoozed = false,
            away = false,
            chiefLed = false,
            worker = worker,
        )

    private fun makeAgent(
        agentId: String,
        name: String?,
        title: String,
        chief: Boolean = false,
        session: Long? = null,
    ): AgentShown =
        AgentShown(
            agentId = agentId,
            name = name,
            cli = "claude",
            title = title,
            status = AgentStatus.IDLE,
            group = AgentGroup.IDLE,
            label = "Idle",
            unread = false,
            subagents = 0L,
            tasks = 0L,
            busy = false,
            failed = false,
            background = false,
            chief = chief,
            session = session,
        )

    private fun makeWorker(
        agentId: String,
        name: String?,
        title: String,
        host: String,
        hostId: String,
    ): RemoteAgent =
        RemoteAgent(
            agentId = agentId,
            name = name,
            cli = "claude",
            title = title,
            status = AgentStatus.IDLE,
            group = AgentGroup.IDLE,
            label = "Idle",
            unread = false,
            subagents = 0L,
            tasks = 0L,
            busy = false,
            failed = false,
            background = false,
            host = host,
            hostId = hostId,
            reachable = true,
        )

    private fun makeChat(agentId: String): ChatInfo =
        ChatInfo(
            agentId = agentId,
            title = "Chat $agentId",
            provider = "claude",
            cwd = "/tmp",
            state = ChatState.READY,
            running = false,
            pendingPermissions = emptyList(),
            permissionMode = PermissionMode.AUTO,
            unread = false,
        )
}
