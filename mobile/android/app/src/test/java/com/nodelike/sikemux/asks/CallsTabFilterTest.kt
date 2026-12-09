package com.nodelike.sikemux.asks

import com.nodelike.sikemux.core.ActiveHostSelection
import com.nodelike.sikemux.core.CallAsker
import com.nodelike.sikemux.core.CallForwarded
import com.nodelike.sikemux.core.CallState
import com.nodelike.sikemux.core.DeviceAccess
import com.nodelike.sikemux.core.DeviceView
import com.nodelike.sikemux.core.HostPhase
import com.nodelike.sikemux.core.HostSnapshot
import com.nodelike.sikemux.core.PairedDevice
import com.nodelike.sikemux.core.PersonCall
import com.nodelike.sikemux.core.ProjectInfo
import com.nodelike.sikemux.core.ShowcaseWorld
import com.nodelike.sikemux.core.Teammate
import com.nodelike.sikemux.core.WireJson
import com.nodelike.sikemux.core.summarizeHostStatus
import com.nodelike.sikemux.home.UnifiedHostEntry
import com.nodelike.sikemux.home.countPendingAsks
import com.nodelike.sikemux.home.hostActivityCounts
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class CallsTabFilterTest {
    private val world = ShowcaseWorld.defaultMultiHost()
    private val studio = ShowcaseWorld.STUDIO_CORE
    private val mini = ShowcaseWorld.MINI_CORE

    private fun baseView(core: String): DeviceView = WireJson.decodeFromString<DeviceView>(world.viewFor(core))

    private fun call(
        id: String,
        raisedAt: Long,
        project: String,
        state: CallState = CallState.OPEN,
        snoozedUntil: Long? = null,
        forwarded: CallForwarded? = null,
        shownIn: List<String>? = null,
    ) = PersonCall(
        id = id,
        project = project,
        asker = CallAsker(agentId = "a-$id", name = "Otter", cli = "claude"),
        shownIn = shownIn,
        question = "Which one?",
        options = emptyList(),
        canHandBack = false,
        raisedAt = raisedAt,
        state = state,
        snoozedUntil = snoozedUntil,
        forwarded = forwarded,
    )

    private fun snapshot(
        core: String,
        calls: List<PersonCall>,
        phase: HostPhase = HostPhase.Online,
    ): HostSnapshot {
        val view = baseView(core)
        val project = ProjectInfo(id = "p-$core", name = "Project $core", path = projectPath(core))
        val workspace = view.workspace.copy(projects = listOf(project))
        return HostSnapshot(
            core = core,
            phase = phase,
            quietReconnect = phase !is HostPhase.Offline,
            view = view.copy(workspace = workspace, calls = calls),
        )
    }

    private fun entry(
        device: PairedDevice,
        snap: HostSnapshot,
    ): UnifiedHostEntry {
        val status = summarizeHostStatus(snap, device)
        val showOnline = status.online || (status.stale && snap.quietReconnect)
        val connecting = !showOnline && status.connecting && status.problem == null
        return UnifiedHostEntry(device.core, device.displayName, device, snap, status, showOnline, connecting)
    }

    private fun device(
        core: String,
        name: String,
    ) = PairedDevice(core = core, access = DeviceAccess.FULL, pairedAt = 0, name = name)

    private fun projectPath(core: String): String = "/work/$core"

    @Test
    fun `answered and closed asks never show`() {
        val path = projectPath(studio)
        val calls =
            listOf(
                call("open", 10, path),
                call("answered", 20, path, CallState.ANSWERED),
                call("closed", 30, path, CallState.CLOSED),
            )
        val asks =
            pendingAsks(
                mapOf(studio to snapshot(studio, calls)),
                listOf(device(studio, "Studio")),
                ActiveHostSelection.All,
            )
        assertEquals(listOf("open"), asks.asks.map { it.call.id })
        assertTrue(asks.loaded)
        assertEquals("Project $studio", asks.asks.single().projectName)
    }

    @Test
    fun `snoozed and forwarded asks are excluded from home pill, chat tray, and active deck`() {
        val now = 1_000_000L
        val path = projectPath(studio)
        val chief = "agent-chief"
        val forwarded =
            CallForwarded(
                to = Teammate(member = "m1", name = "Vikas"),
                org = "org-1",
                at = now - 1_000L,
            )
        val calls =
            listOf(
                call("active", 100, path, shownIn = listOf(chief)),
                call("snoozed-1", 90, path, snoozedUntil = now + 60_000L, shownIn = listOf(chief)),
                call("snoozed-2", 80, path, snoozedUntil = now + 120_000L, shownIn = listOf(chief)),
                call("forwarded-1", 70, path, forwarded = forwarded, shownIn = listOf(chief)),
                call("answered-1", 60, path, state = CallState.ANSWERED, shownIn = listOf(chief)),
            )
        val dev = device(studio, "Studio")
        val snap = snapshot(studio, calls)

        val pending = pendingAsks(mapOf(studio to snap), listOf(dev), ActiveHostSelection.All, nowMs = now)
        assertEquals(listOf("active"), pending.asks.map { it.call.id })
        assertEquals(listOf("snoozed-1", "snoozed-2"), pending.snoozed.map { it.call.id })

        val homeEntries = listOf(entry(dev, snap))
        assertEquals(1, countPendingAsks(homeEntries, activeEntry = null, selectedProject = null, nowMs = now))
        assertEquals(
            1,
            countPendingAsks(homeEntries, activeEntry = homeEntries.single(), selectedProject = null, nowMs = now),
        )
        assertEquals(1, hostActivityCounts(snap.view, nowMs = now).asks)
        assertEquals(listOf("active"), chatOpenCalls(snap.view, chief, nowMs = now).map { it.id })
    }

    @Test
    fun `expired snooze resurfaces into active asks automatically`() {
        val path = projectPath(studio)
        val chief = "agent-chief"
        val wakeAt = 500_000L
        val calls = listOf(call("later", 100, path, snoozedUntil = wakeAt, shownIn = listOf(chief)))
        val dev = device(studio, "Studio")
        val snap = snapshot(studio, calls)

        val before = pendingAsks(mapOf(studio to snap), listOf(dev), ActiveHostSelection.All, nowMs = wakeAt - 1L)
        assertTrue(before.asks.isEmpty())
        assertEquals(listOf("later"), before.snoozed.map { it.call.id })
        assertTrue(chatOpenCalls(snap.view, chief, nowMs = wakeAt - 1L).isEmpty())

        val after = pendingAsks(mapOf(studio to snap), listOf(dev), ActiveHostSelection.All, nowMs = wakeAt)
        assertEquals(listOf("later"), after.asks.map { it.call.id })
        assertTrue(after.snoozed.isEmpty())
        assertEquals(listOf("later"), chatOpenCalls(snap.view, chief, nowMs = wakeAt).map { it.id })
    }

    @Test
    fun `all hosts mode ignores stale offline host asks when another host is reachable`() {
        val studioDev = device(studio, "Studio")
        val miniDev = device(mini, "Mini")
        val studioSnap = snapshot(studio, listOf(call("live", 50, projectPath(studio))), phase = HostPhase.Online)
        val miniSnap =
            snapshot(
                mini,
                listOf(call("stale-offline", 40, projectPath(mini))),
                phase = HostPhase.Offline("Asleep"),
            )
        val snapshots = mapOf(studio to studioSnap, mini to miniSnap)
        val devices = listOf(studioDev, miniDev)

        val all = pendingAsks(snapshots, devices, ActiveHostSelection.All)
        assertEquals(listOf("live"), all.asks.map { it.call.id })

        val entries = listOf(entry(studioDev, studioSnap), entry(miniDev, miniSnap))
        assertEquals(1, countPendingAsks(entries, activeEntry = null, selectedProject = null))

        val singleOffline = pendingAsks(snapshots, devices, ActiveHostSelection.Single(mini))
        assertEquals(listOf("stale-offline"), singleOffline.asks.map { it.call.id })
    }

    @Test
    fun `one host hides the host tag and many hosts show it`() {
        val studioCalls = listOf(call("s1", 10, projectPath(studio)))
        val miniCalls = listOf(call("m1", 20, projectPath(mini)))
        val snapshots = mapOf(studio to snapshot(studio, studioCalls), mini to snapshot(mini, miniCalls))
        val both = listOf(device(studio, "Studio"), device(mini, "Mini"))

        val one = pendingAsks(snapshots, both, ActiveHostSelection.Single(studio))
        assertFalse(one.showsHost)
        assertEquals(listOf("s1"), one.asks.map { it.call.id })
        assertNull(one.asks.single().hostName)

        val all = pendingAsks(snapshots, both, ActiveHostSelection.All)
        assertTrue(all.showsHost)
        assertEquals(setOf("Studio", "Mini"), all.asks.mapNotNull { it.hostName }.toSet())
    }

    @Test
    fun `pending asks are newest first across hosts`() {
        val studioCalls = listOf(call("old", 10, projectPath(studio)), call("new", 50, projectPath(studio)))
        val snapshots =
            mapOf(
                studio to snapshot(studio, studioCalls),
                mini to snapshot(mini, listOf(call("mid", 30, projectPath(mini)))),
            )
        val asks =
            pendingAsks(snapshots, listOf(device(studio, "Studio"), device(mini, "Mini")), ActiveHostSelection.All)
        assertEquals(listOf("new", "mid", "old"), asks.asks.map { it.call.id })
        assertEquals("old", asks.after(asks.asks[1])?.call?.id)
        assertEquals("new", asks.after(asks.asks[2])?.call?.id)
    }

    @Test
    fun `not loaded until a host in scope has a view`() {
        val asks =
            pendingAsks(
                mapOf(studio to HostSnapshot(core = studio)),
                listOf(device(studio, "Studio")),
                ActiveHostSelection.All,
            )
        assertFalse(asks.loaded)
        assertTrue(asks.asks.isEmpty())
    }
}
