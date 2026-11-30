package com.nodelike.sikemux.asks

import com.nodelike.sikemux.core.ActiveHostSelection
import com.nodelike.sikemux.core.CallAsker
import com.nodelike.sikemux.core.CallKind
import com.nodelike.sikemux.core.CallState
import com.nodelike.sikemux.core.DeviceAccess
import com.nodelike.sikemux.core.DeviceView
import com.nodelike.sikemux.core.HostSnapshot
import com.nodelike.sikemux.core.PairedDevice
import com.nodelike.sikemux.core.PersonCall
import com.nodelike.sikemux.core.ProjectInfo
import com.nodelike.sikemux.core.ShowcaseWorld
import com.nodelike.sikemux.core.WireJson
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
    ) = PersonCall(
        id = id,
        project = project,
        kind = CallKind.TASTE,
        asker = CallAsker(agentId = "a-$id", name = "Otter", cli = "claude"),
        question = "Which one?",
        options = emptyList(),
        canHandBack = false,
        raisedAt = raisedAt,
        state = state,
    )

    private fun snapshot(
        core: String,
        calls: List<PersonCall>,
    ): HostSnapshot {
        val view = baseView(core)
        val project = ProjectInfo(id = "p-$core", name = "Project $core", path = projectPath(core))
        val workspace = view.workspace.copy(projects = listOf(project))
        return HostSnapshot(core = core, view = view.copy(workspace = workspace, calls = calls))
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
