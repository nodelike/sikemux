package com.nodelike.sikemux.terminals

import com.nodelike.sikemux.core.Backdrop
import com.nodelike.sikemux.core.DeviceView
import com.nodelike.sikemux.core.FaceStyle
import com.nodelike.sikemux.core.Inbox
import com.nodelike.sikemux.core.Layout
import com.nodelike.sikemux.core.ProjectInfo
import com.nodelike.sikemux.core.SessionExit
import com.nodelike.sikemux.core.SessionInfo
import com.nodelike.sikemux.core.SessionKind
import com.nodelike.sikemux.core.TaskSessionInfo
import com.nodelike.sikemux.core.TaskSource
import com.nodelike.sikemux.core.Workspace
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Test

class TerminalsTabTest {
    @Test
    fun `formats titles and details for task, agent, and exited sessions`() {
        val taskSession =
            makeSession(
                id = 1L,
                running = true,
                task =
                    TaskSessionInfo(
                        executionId = "e1",
                        terminalKey = "k1",
                        taskId = "t1",
                        label = "Build Android",
                        project = "p1",
                        source = TaskSource.PROJECT,
                        command = "./gradlew assembleProdRelease",
                        cwd = "/work/sikemux",
                    ),
            )
        val exitedSession =
            makeSession(
                id = 2L,
                running = false,
                agentType = "zsh",
                exit = SessionExit(code = 137L, signal = "SIGKILL"),
            )

        assertEquals("Build Android", terminalTitle(taskSession))
        assertEquals("./gradlew assembleProdRelease", terminalDetail(taskSession))
        assertEquals("zsh", terminalTitle(exitedSession))
        assertEquals("stopped by SIGKILL", terminalDetail(exitedSession))
    }

    @Test
    fun `groups unified terminals by project and promotes single-host tag to header`() {
        val project = ProjectInfo(id = "p1", name = "sikemux", path = "/work/sikemux")
        val viewA = makeView(listOf(project), listOf(makeSession(id = 1L, project = "p1", running = true)))
        val viewB = makeView(listOf(project), listOf(makeSession(id = 2L, project = "p1", running = true)))
        val viewC = makeView(listOf(project), listOf(makeSession(id = 3L, project = null, running = false)))

        val groups =
            groupUnifiedTerminals(
                listOf(
                    TerminalHostInput("h1", "throne", viewA, stale = false),
                    TerminalHostInput("h2", "temple", viewB, stale = false),
                    TerminalHostInput("h3", "mini", viewC, stale = false),
                ),
            )

        assertEquals(listOf("sikemux", "Other"), groups.map { it.projectName })
        assertNull(groups[0].singleHostName)
        assertEquals("mini", groups[1].singleHostName)
    }

    private fun makeSession(
        id: Long,
        project: String? = null,
        running: Boolean = true,
        agentType: String? = null,
        task: TaskSessionInfo? = null,
        exit: SessionExit? = null,
    ): SessionInfo =
        SessionInfo(
            id = id,
            kind = if (task != null) SessionKind.TASK else SessionKind.TERMINAL,
            running = running,
            cols = 80L,
            rows = 24L,
            attached = 1L,
            project = project,
            agentType = agentType,
            task = task,
            exit = exit,
            killed = false,
            unread = false,
        )

    private fun makeView(
        projects: List<ProjectInfo>,
        sessions: List<SessionInfo>,
    ): DeviceView =
        DeviceView(
            workspace =
                Workspace(
                    projects = projects,
                    launchers = emptyList(),
                    palette = emptyMap(),
                    backdrop = Backdrop(texture = false),
                ),
            sessions = sessions,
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
            layout = Layout(),
            faceStyle = FaceStyle(on = true, pack = "all", shape = "mixed", motion = true),
        )
}
