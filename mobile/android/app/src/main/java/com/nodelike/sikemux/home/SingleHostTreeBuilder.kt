package com.nodelike.sikemux.home

import com.nodelike.sikemux.core.AgentGroup
import com.nodelike.sikemux.core.DeviceView
import com.nodelike.sikemux.core.ProjectInfo
import com.nodelike.sikemux.core.ProjectPlace
import com.nodelike.sikemux.core.places
import com.nodelike.sikemux.core.shownProjects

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
    val blockedIds =
        main.filter { it.agent?.group == AgentGroup.BLOCKED || it.worker?.group == AgentGroup.BLOCKED }
            .mapTo(HashSet()) { it.id }
    val needingAbove = ancestorsAbove(main.map { it.asLeaf() }, blockedIds)
    val teams = buildScopedTeams(host, view, main, scope, provider)
    val multiProject =
        if (scope != null) {
            false
        } else {
            val distinctProjects = HashSet<String>()
            view.workspace.shownProjects.forEach { project ->
                if (project.chief != null || project.chiefHome != null || (project.agents ?: 0L) > 0L) {
                    distinctProjects.add(project.id)
                }
            }
            main.forEach { item ->
                val key = item.project ?: item.place?.name
                if (!key.isNullOrBlank()) distinctProjects.add(key)
            }
            distinctProjects.size > 1
        }

    return UnifiedTreeResult(
        teams = teams,
        snoozed = snoozed,
        names = names,
        needingAbove = needingAbove,
        needsYouAgentIds = blockedIds,
        multiProject = multiProject,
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
    val places = view.places
    val here = collectLocalHostItems(host, view, scope, provider, flat, chiefs, places)
    val seen = here.mapTo(HashSet()) { it.id }
    val workers = collectRemoteHostItems(host, view, provider, flat, chiefs, places, seen)
    val combined = here + workers
    if (scope == null) return combined
    val tops = topOfTree(combined.map { it.asLeaf() })
    return combined.filter { item ->
        item.worker == null || item.project == scope.id || tops[item.id] in seen
    }
}

private fun collectLocalHostItems(
    host: UnifiedHostEntry,
    view: DeviceView,
    scope: ProjectInfo?,
    provider: String,
    flat: Boolean,
    chiefs: Set<String>,
    places: Map<String, ProjectPlace>,
): List<UnifiedItem> =
    view.inbox.agents
        .filter { listedInScope(scope, provider, it.project, it.cli) && (flat || it.chief != true) }
        .map { shown ->
            UnifiedItem(
                id = shown.agentId,
                host = host,
                lead = if (flat) null else shown.lead?.takeIf { it !in chiefs },
                project = shown.project,
                place = shown.project?.let(places::get) ?: shown.projectName?.let(::ProjectPlace),
                snoozed = shown.snoozedUntil != null,
                away = shown.snoozedUntil != null || shown.settledAt != null,
                chiefLed = !flat && shown.lead != null && shown.lead in chiefs,
                startedAt = shown.startedAt,
                agent = shown,
            )
        }

private fun collectRemoteHostItems(
    host: UnifiedHostEntry,
    view: DeviceView,
    provider: String,
    flat: Boolean,
    chiefs: Set<String>,
    places: Map<String, ProjectPlace>,
    seen: Set<String>,
): List<UnifiedItem> =
    view.inbox.remoteAgents
        .filter { it.reachable && it.agentId !in seen && listedInScope(null, provider, null, it.cli) }
        .map { worker ->
            UnifiedItem(
                id = worker.agentId,
                host = host,
                lead = if (flat) null else worker.lead?.takeIf { it !in chiefs },
                project = worker.project,
                place = worker.project?.let(places::get) ?: worker.projectName?.let(::ProjectPlace),
                snoozed = worker.snoozedUntil != null,
                away = worker.snoozedUntil != null || worker.settledAt != null,
                chiefLed = !flat && worker.lead != null && worker.lead in chiefs,
                startedAt = worker.startedAt,
                worker = worker,
            )
        }

private fun buildScopedTeams(
    host: UnifiedHostEntry,
    view: DeviceView,
    open: List<UnifiedItem>,
    scope: ProjectInfo?,
    provider: String,
): List<UnifiedTeam> {
    if (provider != "all") return listOf(UnifiedTeam(id = "", items = sortTreeItems(open)))
    if (scope != null) {
        val chief = view.inbox.agents.firstOrNull { it.chief == true && it.project == scope.id }
        val split = byStarter(open)
        val sorted = sortChildTreeItems(split.led) + sortTreeItems(split.own)
        return listOf(UnifiedTeam(id = scope.id, host = host, project = scope, chief = chief, items = sorted))
    }
    val shownProjects =
        view.workspace.shownProjects.filter { project ->
            project.chief != null || project.chiefHome != null || (project.agents ?: 0L) > 0L
        }
    val chiefInputs =
        shownProjects.map { project ->
            val chief = view.inbox.agents.firstOrNull { it.chief == true && it.project == project.id }
            ChiefTreeInput(
                id = project.id,
                host = host,
                project = project,
                chief = chief,
                projectKey = project.id,
            )
        }
    return buildGlobalTeams(chiefInputs, open)
}
