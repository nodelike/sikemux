package com.nodelike.sikemux.home

import com.nodelike.sikemux.core.AgentGroup
import com.nodelike.sikemux.core.DeviceView
import com.nodelike.sikemux.core.ProjectInfo

fun listedInScope(
    scope: ProjectInfo?,
    provider: String,
    projectId: String?,
    agentProvider: String?,
): Boolean = (scope == null || projectId == scope.id) && (provider == "all" || agentProvider == provider)

fun buildSingleHostTeams(
    host: UnifiedHostEntry,
    scope: ProjectInfo?,
    provider: String,
): UnifiedTreeResult {
    val view = host.view ?: return UnifiedTreeResult(emptyList(), emptyList(), emptyMap(), emptySet(), emptySet())
    val flat = provider != "all"
    val chiefs = view.inbox.agents.mapNotNullTo(HashSet()) { if (it.chief == true) it.agentId else null }
    val names = collectSingleHostNames(view)
    val items = collectSingleHostItems(host, view, scope, provider, flat, chiefs)

    val leaves = items.map { it.asLeaf() }
    val activeIds = items.filterNot { it.away }.map { it.id }
    val leading = ancestorsAbove(leaves, activeIds)
    val main = items.filter { !it.away || it.id in leading }
    val snoozed = items.filter { it.snoozed && it.id !in leading }
    val blockedIds = main.filter { it.agent?.group == AgentGroup.BLOCKED }.mapTo(HashSet()) { it.id }
    val needingAbove = ancestorsAbove(main.map { it.asLeaf() }, blockedIds)
    val teams = buildScopedTeams(host, view, main, scope, provider)

    return UnifiedTreeResult(
        teams = teams,
        snoozed = snoozed,
        names = names,
        needingAbove = needingAbove,
        needsYouAgentIds = blockedIds,
    )
}

private fun collectSingleHostNames(view: DeviceView): Map<String, String> {
    val names = HashMap<String, String>()
    for (agent in view.inbox.agents) {
        agent.name?.let { names[agent.agentId] = it }
    }
    for (worker in view.inbox.remoteAgents) {
        val workerName = worker.name
        if (workerName != null && worker.agentId !in names) {
            names[worker.agentId] = workerName
        }
    }
    return names
}

private fun collectSingleHostItems(
    host: UnifiedHostEntry,
    view: DeviceView,
    scope: ProjectInfo?,
    provider: String,
    flat: Boolean,
    chiefs: Set<String>,
): List<UnifiedItem> {
    fun leadOf(raw: String?): String? = if (flat || raw == null || raw in chiefs) null else raw

    val here =
        view.inbox.agents
            .filter { listedInScope(scope, provider, it.project, it.cli) && (flat || it.chief != true) }
            .map { shown ->
                UnifiedItem(
                    id = shown.agentId,
                    host = host,
                    lead = leadOf(shown.lead),
                    project = shown.project,
                    snoozed = shown.snoozedUntil != null,
                    away = shown.snoozedUntil != null || shown.settledAt != null,
                    chiefLed = !flat && shown.lead != null && shown.lead in chiefs,
                    startedAt = shown.startedAt,
                    agent = shown,
                )
            }
    val seen = here.mapTo(HashSet()) { it.id }
    val workers =
        view.inbox.remoteAgents
            .filter { it.agentId !in seen && listedInScope(null, provider, null, it.cli) }
            .map { worker ->
                UnifiedItem(
                    id = worker.agentId,
                    host = host,
                    lead = leadOf(worker.lead),
                    project = worker.project,
                    snoozed = worker.snoozedUntil != null,
                    away = worker.snoozedUntil != null || worker.settledAt != null,
                    chiefLed = !flat && worker.lead != null && worker.lead in chiefs,
                    startedAt = worker.startedAt,
                    worker = worker,
                )
            }
    val combined = here + workers
    if (scope == null) return combined
    val tops = topOfTree(combined.map { it.asLeaf() })
    return combined.filter { item ->
        item.worker == null || item.project == scope.id || tops[item.id] in seen
    }
}

private fun buildScopedTeams(
    host: UnifiedHostEntry,
    view: DeviceView,
    open: List<UnifiedItem>,
    scope: ProjectInfo?,
    provider: String,
): List<UnifiedTeam> {
    if (provider != "all") return listOf(UnifiedTeam(id = "", items = open))
    if (scope != null) {
        val chief = view.inbox.agents.firstOrNull { it.chief == true && it.project == scope.id }
        return listOf(UnifiedTeam(id = scope.id, host = host, project = scope, chief = chief, items = open))
    }
    val shownProjects =
        view.workspace.projects.filter { project ->
            project.chief != null || project.chiefHome != null || (project.agents ?: 0L) > 0L
        }
    val ranked =
        shownProjects
            .withIndex()
            .sortedWith(compareBy({ projectStandingRank(it.value) }, { it.index }))
            .map { it.value }
    val byId = open.associateBy { it.id }
    val tops = topOfTree(open.map { it.asLeaf() })
    val placed = shownProjects.mapTo(HashSet()) { it.id }

    val teams =
        ranked.map { project ->
            val chief = view.inbox.agents.firstOrNull { it.chief == true && it.project == project.id }
            UnifiedTeam(
                id = project.id,
                host = host,
                project = project,
                chief = chief,
                items = open.filter { byId[tops[it.id]]?.project == project.id },
            )
        }.toMutableList()

    val loose =
        open.filter { item ->
            val project = byId[tops[item.id]]?.project
            project == null || project !in placed
        }
    if (loose.isNotEmpty()) teams.add(UnifiedTeam(id = "", items = loose))
    return teams
}
