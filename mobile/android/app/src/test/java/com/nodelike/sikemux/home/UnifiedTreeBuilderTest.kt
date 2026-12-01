package com.nodelike.sikemux.home

import com.nodelike.sikemux.core.AgentGroup
import com.nodelike.sikemux.core.AgentShown
import com.nodelike.sikemux.core.AgentStatus
import com.nodelike.sikemux.core.Backdrop
import com.nodelike.sikemux.core.CallAsker
import com.nodelike.sikemux.core.CallKind
import com.nodelike.sikemux.core.CallState
import com.nodelike.sikemux.core.ChiefHome
import com.nodelike.sikemux.core.DeviceAccess
import com.nodelike.sikemux.core.DeviceView
import com.nodelike.sikemux.core.FaceStyle
import com.nodelike.sikemux.core.HostPhase
import com.nodelike.sikemux.core.HostSnapshot
import com.nodelike.sikemux.core.Inbox
import com.nodelike.sikemux.core.Layout
import com.nodelike.sikemux.core.PairedDevice
import com.nodelike.sikemux.core.PersonCall
import com.nodelike.sikemux.core.ProjectInfo
import com.nodelike.sikemux.core.ProjectStanding
import com.nodelike.sikemux.core.RemoteAgent
import com.nodelike.sikemux.core.Workspace
import com.nodelike.sikemux.core.summarizeHostStatus
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class UnifiedTreeBuilderTest {
    @Test
    fun `interleaves projects globally by tree urgency and recency while keeping chief-led trees nested`() {
        val swishx =
            makeProject(
                id = "p-swishx",
                name = "swishx",
                standing = ProjectStanding.AT_REST,
                chief = "c-swishx",
                agents = 2,
            )
        val sikemux =
            makeProject(
                id = "p-sikemux",
                name = "sikemux",
                standing = ProjectStanding.NEEDS_YOU,
                chief = "c-sikemux",
                agents = 3,
            )
        val miq =
            makeProject(
                id = "p-miq",
                name = "marketingiq",
                standing = ProjectStanding.NEEDS_YOU,
                chief = "c-miq",
                agents = 2,
            )

        val view =
            makeView(
                projects = listOf(swishx, sikemux, miq),
                agents =
                    listOf(
                        makeAgent(
                            agentId = "c-swishx",
                            title = "@Chief",
                            chief = true,
                            project = "p-swishx",
                            activeAt = 100L,
                        ),
                        makeAgent(
                            agentId = "a-swish-1",
                            title = "Pharma Ads",
                            name = "Nakazato",
                            project = "p-swishx",
                            lead = "c-swishx",
                            group = AgentGroup.WORKING,
                            activeAt = 300L,
                        ),
                        makeAgent(
                            agentId = "c-sikemux",
                            title = "@Chief",
                            chief = true,
                            project = "p-sikemux",
                            group = AgentGroup.BLOCKED,
                            activeAt = 900L,
                        ),
                        makeAgent(
                            agentId = "a-sike-1",
                            title = "Restore Tree",
                            name = "Tashigi",
                            project = "p-sikemux",
                            lead = "c-sikemux",
                            activeAt = 200L,
                        ),
                        makeAgent(
                            agentId = "a-sike-sub",
                            title = "iOS Parity",
                            name = "Zoro",
                            project = "p-sikemux",
                            lead = "a-sike-1",
                            activeAt = 250L,
                        ),
                        makeAgent(
                            agentId = "a-sike-own",
                            title = "Manual chat",
                            name = "Luffy",
                            project = "p-sikemux",
                            group = AgentGroup.IDLE,
                            activeAt = 1000L,
                        ),
                        makeAgent(
                            agentId = "c-miq",
                            title = "@Chief",
                            chief = true,
                            project = "p-miq",
                            group = AgentGroup.BLOCKED,
                            activeAt = 500L,
                        ),
                        makeAgent(
                            agentId = "a-miq-1",
                            title = "Glossy sheet",
                            name = "Judeau",
                            project = "p-miq",
                            lead = "c-miq",
                            activeAt = 400L,
                        ),
                    ),
            )

        val result = buildUnifiedTeams(listOf(makeHost("throne", "throne", view)))

        // Blocked sikemux chief -> Blocked marketingiq chief -> Working swishx chief (via child rollup) -> Idle sikemux own
        assertEquals(
            listOf("sikemux", "marketingiq", "swishx", null),
            result.teams.map { it.project?.name },
        )
        assertTrue(result.multiProject)

        val sikeTeam = result.teams.first()
        val split = byStarter(sikeTeam.items)
        assertEquals(listOf("a-sike-1", "a-sike-sub"), split.led.map { it.id })
        assertTrue(split.own.isEmpty())

        val ownTeam = result.teams.last()
        assertEquals(listOf("a-sike-own"), ownTeam.items.map { it.id })
        assertEquals("sikemux", ownTeam.items.first().projectName)

        val placed = layoutTree(split.led, UnifiedItem::asLeaf, rootDepth = 1, folded = emptySet())
        assertEquals(
            listOf(
                listOf("a-sike-1", 1, true, 1, listOf(TreeLineKind.Corner)),
                listOf("a-sike-sub", 2, false, 0, listOf(TreeLineKind.Blank, TreeLineKind.Corner)),
            ),
            placed.map { listOf(it.item.id, it.depth, it.open, it.below, it.lines) },
        )
    }

    @Test
    fun `hoists idle parent tree when descendant needs you and keeps single-project clean`() {
        val sikemux = makeProject(id = "p-sike", name = "sikemux", chief = "c-sike", agents = 3)
        val miq = makeProject(id = "p-miq", name = "marketingiq", chief = "c-miq", agents = 1)
        val view =
            makeView(
                projects = listOf(sikemux, miq),
                agents =
                    listOf(
                        makeAgent(
                            agentId = "c-sike",
                            title = "@Chief",
                            chief = true,
                            project = "p-sike",
                            activeAt = 100L,
                        ),
                        makeAgent(agentId = "a-parent", title = "Idle parent", project = "p-sike", activeAt = 50L),
                        makeAgent(
                            agentId = "a-child",
                            title = "Blocked child",
                            project = "p-sike",
                            lead = "a-parent",
                            group = AgentGroup.BLOCKED,
                            activeAt = 800L,
                        ),
                        makeAgent(
                            agentId = "c-miq",
                            title = "@Chief",
                            chief = true,
                            project = "p-miq",
                            activeAt = 900L,
                        ),
                    ),
            )

        val all = buildSingleHostTeams(makeHost("throne", "throne", view), scope = null, provider = "all")
        assertTrue(all.multiProject)
        assertEquals(listOf("own:throne:a-parent", "p-miq", "p-sike"), all.teams.map { it.id })
        assertEquals(listOf("a-parent", "a-child"), all.teams.first().items.map { it.id })

        val scoped = buildSingleHostTeams(makeHost("throne", "throne", view), scope = sikemux, provider = "all")
        assertFalse(scoped.multiProject)
        assertEquals(listOf("p-sike"), scoped.teams.map { it.id })
    }

    @Test
    fun `folds multi-host copies sharing identity under chief owner and deduplicates remote workers`() {
        val throneProj =
            makeProject(
                id = "p-throne",
                name = "sikemux",
                identity = "github.com/nodelike/sikemux",
                standing = ProjectStanding.AT_WORK,
                chief = "c-throne",
                agents = 2,
            )
        val templeProj =
            makeProject(
                id = "p-temple",
                name = "sikemux",
                identity = "github.com/nodelike/sikemux",
                standing = ProjectStanding.NEEDS_YOU,
                chiefHome = ChiefHome(host = "throne", hostName = "throne", agentId = "c-throne"),
                agents = 1,
            )
        val templeOther =
            makeProject(
                id = "p-other",
                name = "other",
                standing = ProjectStanding.AT_WORK,
                chief = "c-other",
                agents = 1,
            )

        val remoteWorker =
            makeRemoteWorker(
                agentId = "w-temple",
                title = "Remote build",
                name = "Sanji",
                project = "p-throne",
                lead = "c-throne",
                startedAt = 200L,
                host = "temple",
                hostId = "temple",
            )

        val throneView =
            makeView(
                projects = listOf(throneProj),
                agents =
                    listOf(
                        makeAgent(agentId = "c-throne", title = "@Chief", chief = true, project = "p-throne"),
                        makeAgent(
                            agentId = "a-throne",
                            title = "Main work",
                            name = "Nami",
                            project = "p-throne",
                            lead = "c-throne",
                            startedAt = 100L,
                        ),
                    ),
                remoteAgents = listOf(remoteWorker),
            )
        val templeView =
            makeView(
                projects = listOf(templeOther, templeProj),
                agents =
                    listOf(
                        makeAgent(agentId = "c-other", title = "@Chief", chief = true, project = "p-other"),
                        makeAgent(
                            agentId = "w-temple",
                            title = "Remote build",
                            name = "Sanji",
                            project = "p-temple",
                            startedAt = 200L,
                        ),
                    ),
            )

        val hosts = listOf(makeHost("throne", "throne", throneView), makeHost("temple", "temple", templeView))
        val result = buildUnifiedTeams(hosts)

        assertEquals(listOf("sikemux", "other"), result.teams.map { it.project?.name })
        assertEquals("throne", result.teams.first().host?.core)
        assertEquals("c-throne", result.teams.first().chief?.agentId)

        val split = byStarter(result.teams.first().items)
        assertEquals(
            listOf(
                Triple("w-temple", "temple", true),
                Triple("a-throne", "throne", true),
            ),
            split.led.map { Triple(it.id, it.host.core, it.agent != null && it.worker == null) },
        )
    }

    @Test
    fun `keeps settled leads dimmed while descendants work and separates idle snoozed agents`() {
        val proj =
            makeProject(
                id = "p-1",
                name = "sikemux",
                standing = ProjectStanding.AT_WORK,
                chief = "c-1",
                agents = 3,
            )
        val view =
            makeView(
                projects = listOf(proj),
                agents =
                    listOf(
                        makeAgent(agentId = "c-1", title = "@Chief", chief = true, project = "p-1"),
                        makeAgent(
                            agentId = "a-lead",
                            title = "Settled lead",
                            project = "p-1",
                            lead = "c-1",
                            settledAt = 1000L,
                        ),
                        makeAgent(agentId = "a-child", title = "Active child", project = "p-1", lead = "a-lead"),
                        makeAgent(
                            agentId = "a-snoozed",
                            title = "Snoozed agent",
                            project = "p-1",
                            lead = "c-1",
                            snoozedUntil = 999_999_999L,
                        ),
                    ),
            )

        val result = buildUnifiedTeams(listOf(makeHost("throne", "throne", view)))
        assertEquals(listOf("a-lead", "a-child"), result.teams.first().items.map { it.id })
        assertEquals(listOf("a-snoozed"), result.snoozed.map { it.id })
    }

    @Test
    fun `suppresses host tags whenever user has only one paired host`() {
        assertFalse(shouldShowHostTag(hostCount = 1, rowHostCore = "throne", teamHostCore = null))
        assertFalse(shouldShowHostTag(hostCount = 1, rowHostCore = "throne", teamHostCore = "temple"))
        assertTrue(shouldShowHostTag(hostCount = 2, rowHostCore = "temple", teamHostCore = "throne"))
        assertFalse(shouldShowHostTag(hostCount = 2, rowHostCore = "throne", teamHostCore = "throne"))
        assertTrue(shouldShowHostTag(hostCount = 2, rowHostCore = "throne", teamHostCore = null))
    }

    @Test
    fun `excludes asks from agents tab needs-you set`() {
        val proj =
            makeProject(
                id = "p-1",
                name = "sikemux",
                standing = ProjectStanding.NEEDS_YOU,
                chief = "c-1",
                agents = 2,
            )
        val openAsk =
            PersonCall(
                id = "call-1",
                project = "/work/sikemux",
                asker = CallAsker(agentId = "a-working", name = "Otter", cli = "claude"),
                kind = CallKind.TASTE,
                question = "Pick a layout?",
                options = emptyList(),
                canHandBack = true,
                raisedAt = 100L,
                state = CallState.OPEN,
            )
        val view =
            makeView(
                projects = listOf(proj),
                agents =
                    listOf(
                        makeAgent(agentId = "c-1", title = "@Chief", chief = true, project = "p-1"),
                        makeAgent(
                            agentId = "a-working",
                            title = "Working agent",
                            name = "Otter",
                            project = "p-1",
                            lead = "c-1",
                            group = AgentGroup.WORKING,
                        ),
                        makeAgent(
                            agentId = "a-blocked",
                            title = "Blocked agent",
                            name = "Nami",
                            project = "p-1",
                            lead = "c-1",
                            group = AgentGroup.BLOCKED,
                        ),
                    ),
                calls = listOf(openAsk),
            )

        val unified = buildUnifiedTeams(listOf(makeHost("throne", "throne", view)))
        assertEquals(setOf("a-blocked"), unified.needsYouAgentIds)
        assertFalse("call-1" in unified.needsYouAgentIds)
        assertFalse("a-working" in unified.needsYouAgentIds)

        val single = buildSingleHostTeams(makeHost("throne", "throne", view), scope = null, provider = "all")
        assertEquals(setOf("a-blocked"), single.needsYouAgentIds)
        assertFalse("call-1" in single.needsYouAgentIds)
        assertEquals(1, openCallsOf(view).size)
    }

    @Test
    fun `stabilizes team order while finger is down`() {
        val teams = listOf(UnifiedTeam(id = "b"), UnifiedTeam(id = "a"), UnifiedTeam(id = "c"))
        val stabilized = keptStillTeams(teams, heldOrder = listOf("a", "b"))
        assertEquals(listOf("a", "b", "c"), stabilized.map { it.id })
    }

    private fun makeProject(
        id: String,
        name: String,
        identity: String? = null,
        standing: ProjectStanding? = null,
        chief: String? = null,
        chiefHome: ChiefHome? = null,
        agents: Long? = null,
    ): ProjectInfo =
        ProjectInfo(
            id = id,
            name = name,
            path = "/work/$name",
            identity = identity,
            standing = standing,
            chief = chief,
            chiefHome = chiefHome,
            agents = agents,
        )

    private fun makeAgent(
        agentId: String,
        title: String,
        name: String? = null,
        chief: Boolean? = null,
        project: String? = null,
        lead: String? = null,
        group: AgentGroup = AgentGroup.IDLE,
        activeAt: Long? = null,
        startedAt: Long? = null,
        snoozedUntil: Long? = null,
        settledAt: Long? = null,
    ): AgentShown =
        AgentShown(
            agentId = agentId,
            chief = chief,
            name = name,
            cli = "claude",
            title = title,
            status = AgentStatus.IDLE,
            group = group,
            label = "Idle",
            unread = false,
            subagents = 0L,
            tasks = 0L,
            busy = false,
            failed = false,
            background = false,
            activeAt = activeAt,
            startedAt = startedAt,
            lead = lead,
            project = project,
            snoozedUntil = snoozedUntil,
            settledAt = settledAt,
        )

    private fun makeRemoteWorker(
        agentId: String,
        title: String,
        name: String?,
        project: String?,
        lead: String?,
        startedAt: Long?,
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
            startedAt = startedAt,
            lead = lead,
            project = project,
            host = host,
            hostId = hostId,
            reachable = true,
        )

    private fun makeView(
        projects: List<ProjectInfo>,
        agents: List<AgentShown>,
        remoteAgents: List<RemoteAgent> = emptyList(),
        calls: List<PersonCall> = emptyList(),
    ): DeviceView =
        DeviceView(
            workspace =
                Workspace(
                    projects = projects,
                    launchers = emptyList(),
                    palette = emptyMap(),
                    backdrop = Backdrop(texture = false),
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
                    remoteAgents = remoteAgents,
                    agents = agents,
                    projects = emptyMap(),
                    needs = emptyMap(),
                ),
            calls = calls,
            layout = Layout(),
            faceStyle = FaceStyle(on = true, pack = "all", shape = "mixed", motion = true),
        )

    private fun makeHost(
        core: String,
        name: String,
        view: DeviceView,
    ): UnifiedHostEntry {
        val device = PairedDevice(core = core, access = DeviceAccess.FULL, pairedAt = 1L, name = name)
        val snapshot = HostSnapshot(core = core, phase = HostPhase.Online, view = view)
        val status = summarizeHostStatus(snapshot, device)
        return UnifiedHostEntry(
            core = core,
            name = name,
            device = device,
            snapshot = snapshot,
            status = status,
            showOnline = true,
            connecting = false,
        )
    }
}
