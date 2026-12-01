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
    fun `interleaves projects globally by tree recency while keeping chief-led trees nested`() {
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

        assertEquals(
            listOf(null, "sikemux", "marketingiq", "swishx"),
            result.teams.map { it.project?.name },
        )
        assertTrue(result.multiProject)

        val ownTeam = result.teams.first()
        assertEquals(listOf("a-sike-own"), ownTeam.items.map { it.id })
        assertEquals("sikemux", ownTeam.items.first().projectName)

        val sikeTeam = result.teams[1]
        val split = byStarter(sikeTeam.items)
        assertEquals(listOf("a-sike-1", "a-sike-sub"), split.led.map { it.id })
        assertTrue(split.own.isEmpty())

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
    fun `hoists idle parent tree by descendant recency and keeps single-project clean`() {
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
        assertEquals(listOf("p-miq", "own:throne:a-parent", "p-sike"), all.teams.map { it.id })
        assertEquals(listOf("a-parent", "a-child"), all.teams[1].items.map { it.id })

        val scoped = buildSingleHostTeams(makeHost("throne", "throne", view), scope = sikemux, provider = "all")
        assertFalse(scoped.multiProject)
        assertEquals(listOf("p-sike"), scoped.teams.map { it.id })
    }

    @Test
    fun `ranks just-messaged working chief above stale multi-day open asks and rolls up child activity`() {
        val dayMs = 86_400_000L
        val now = 100 * dayMs
        val sikemux =
            makeProject(
                id = "p-sikemux",
                name = "sikemux",
                standing = ProjectStanding.AT_WORK,
                chief = "c-sikemux",
                agents = 2,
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
                projects = listOf(miq, sikemux),
                agents =
                    listOf(
                        makeAgent(
                            agentId = "c-miq",
                            title = "@Chief",
                            chief = true,
                            project = "p-miq",
                            group = AgentGroup.BLOCKED,
                            activeAt = now - 5 * dayMs,
                        ),
                        makeAgent(
                            agentId = "a-soujiro",
                            title = "Stale worker",
                            name = "Soujiro",
                            project = "p-miq",
                            lead = "c-miq",
                            group = AgentGroup.WORKING,
                            activeAt = now - 5 * dayMs,
                        ),
                        makeAgent(
                            agentId = "a-bakugo",
                            title = "Storage cleanup",
                            name = "Bakugo",
                            project = "p-sikemux",
                            group = AgentGroup.BLOCKED,
                            activeAt = now - 6 * dayMs,
                        ),
                        makeAgent(
                            agentId = "c-sikemux",
                            title = "@Chief",
                            chief = true,
                            project = "p-sikemux",
                            group = AgentGroup.WORKING,
                            activeAt = now,
                        ),
                    ),
            )

        val result = buildUnifiedTeams(listOf(makeHost("throne", "throne", view)))
        assertEquals(
            listOf("throne:p-sikemux", "throne:p-miq", "own:throne:a-bakugo"),
            result.teams.map { it.id },
        )

        val childActiveView =
            makeView(
                projects = listOf(miq, sikemux),
                agents =
                    view.inbox.agents.map { agent ->
                        if (agent.agentId == "a-soujiro") agent.copy(activeAt = now + 1_000L) else agent
                    },
            )
        val rolledUp = buildUnifiedTeams(listOf(makeHost("throne", "throne", childActiveView)))
        assertEquals(
            listOf("throne:p-miq", "throne:p-sikemux", "own:throne:a-bakugo"),
            rolledUp.teams.map { it.id },
        )
    }

    @Test
    fun `keeps child teammates stable across live activity ticks while top-level stays recency-first`() {
        val dayMs = 86_400_000L
        val now = 100 * dayMs
        val sikemux =
            makeProject(
                id = "p-sikemux",
                name = "sikemux",
                standing = ProjectStanding.AT_WORK,
                chief = "c-sikemux",
                agents = 4,
            )
        val miq =
            makeProject(
                id = "p-miq",
                name = "marketingiq",
                standing = ProjectStanding.NEEDS_YOU,
                chief = "c-miq",
                agents = 1,
            )

        fun buildTick(
            olderActive: Long,
            newerActive: Long,
            olderGroup: AgentGroup,
            grandOlderActive: Long,
            grandNewerActive: Long,
        ): UnifiedTreeResult {
            val view =
                makeView(
                    projects = listOf(miq, sikemux),
                    agents =
                        listOf(
                            makeAgent(
                                agentId = "c-miq",
                                title = "@Chief",
                                chief = true,
                                project = "p-miq",
                                group = AgentGroup.BLOCKED,
                                activeAt = now - 5 * dayMs,
                            ),
                            makeAgent(
                                agentId = "c-sikemux",
                                title = "@Chief",
                                chief = true,
                                project = "p-sikemux",
                                group = AgentGroup.WORKING,
                                activeAt = now,
                            ),
                            makeAgent(
                                agentId = "w-older",
                                title = "Older worker",
                                name = "Furuta",
                                project = "p-sikemux",
                                lead = "c-sikemux",
                                group = olderGroup,
                                startedAt = now - 20_000L,
                                activeAt = olderActive,
                            ),
                            makeAgent(
                                agentId = "w-newer",
                                title = "Newer worker",
                                name = "Jinshi",
                                project = "p-sikemux",
                                lead = "c-sikemux",
                                group = AgentGroup.WORKING,
                                startedAt = now - 10_000L,
                                activeAt = newerActive,
                            ),
                            makeAgent(
                                agentId = "g-older",
                                title = "Older grandchild",
                                name = "Zeno",
                                project = "p-sikemux",
                                lead = "w-newer",
                                group = AgentGroup.WORKING,
                                startedAt = now - 8_000L,
                                activeAt = grandOlderActive,
                            ),
                            makeAgent(
                                agentId = "g-newer",
                                title = "Newer grandchild",
                                name = "Hanayama",
                                project = "p-sikemux",
                                lead = "w-newer",
                                group = AgentGroup.WORKING,
                                startedAt = now - 5_000L,
                                activeAt = grandNewerActive,
                            ),
                        ),
                )
            return buildUnifiedTeams(listOf(makeHost("throne", "throne", view)))
        }

        val expectedOrder = listOf("w-newer", "g-newer", "g-older", "w-older")
        val tick1 =
            buildTick(
                olderActive = now + 5_000L,
                newerActive = now + 1_000L,
                olderGroup = AgentGroup.BLOCKED,
                grandOlderActive = now + 6_000L,
                grandNewerActive = now + 1_000L,
            )
        val tick2 =
            buildTick(
                olderActive = now + 5_000L,
                newerActive = now + 9_000L,
                olderGroup = AgentGroup.WORKING,
                grandOlderActive = now + 6_000L,
                grandNewerActive = now + 10_000L,
            )
        val tick3 =
            buildTick(
                olderActive = now + 12_000L,
                newerActive = now + 9_000L,
                olderGroup = AgentGroup.WORKING,
                grandOlderActive = now + 15_000L,
                grandNewerActive = now + 10_000L,
            )

        for (tick in listOf(tick1, tick2, tick3)) {
            assertEquals(listOf("throne:p-sikemux", "throne:p-miq"), tick.teams.map { it.id })
            assertEquals(expectedOrder, tick.teams.first().items.map { it.id })
        }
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
