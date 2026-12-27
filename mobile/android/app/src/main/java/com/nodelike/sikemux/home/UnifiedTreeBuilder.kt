package com.nodelike.sikemux.home

import androidx.compose.runtime.Immutable
import com.nodelike.sikemux.core.AgentGroup
import com.nodelike.sikemux.core.AgentShown
import com.nodelike.sikemux.core.ProjectInfo
import com.nodelike.sikemux.core.ProjectPlace
import com.nodelike.sikemux.core.ProjectStanding
import com.nodelike.sikemux.core.RemoteAgent
import com.nodelike.sikemux.core.foldKey
import com.nodelike.sikemux.core.places
import com.nodelike.sikemux.core.shownProjects

@Immutable
data class UnifiedItem(
    val id: String,
    val host: UnifiedHostEntry,
    val lead: String? = null,
    val project: String? = null,
    val place: ProjectPlace? = null,
    val snoozed: Boolean = false,
    val away: Boolean = false,
    val chiefLed: Boolean = false,
    val startedAt: Long? = null,
    val agent: AgentShown? = null,
    val worker: RemoteAgent? = null,
) {
    fun asLeaf(): TreeLeaf = TreeLeaf(id = id, lead = lead)
}

@Immutable
data class UnifiedTeam(
    val id: String,
    val host: UnifiedHostEntry? = null,
    val project: ProjectInfo? = null,
    val chief: AgentShown? = null,
    val items: List<UnifiedItem> = emptyList(),
)

@Immutable
data class StarterSplit(
    val led: List<UnifiedItem>,
    val own: List<UnifiedItem>,
)

@Immutable
data class UnifiedTreeResult(
    val teams: List<UnifiedTeam>,
    val snoozed: List<UnifiedItem>,
    val names: Map<String, String>,
    val needingAbove: Set<String>,
    val needsYouAgentIds: Set<String>,
    val multiProject: Boolean = false,
)

fun projectStandingRank(project: ProjectInfo): Int =
    when (project.standing) {
        ProjectStanding.NEEDS_YOU -> 0
        ProjectStanding.AT_WORK -> 1
        ProjectStanding.AT_REST, ProjectStanding.UNKNOWN, null -> 2
    }

fun byStarter(items: List<UnifiedItem>): StarterSplit {
    if (items.isEmpty()) return StarterSplit(emptyList(), emptyList())
    val byId = items.associateBy { it.id }
    val tops = topOfTree(items.map { it.asLeaf() })
    val led = mutableListOf<UnifiedItem>()
    val own = mutableListOf<UnifiedItem>()
    for (item in items) {
        if (byId[tops[item.id]]?.chiefLed == true) led.add(item) else own.add(item)
    }
    return StarterSplit(led = led, own = own)
}

fun keptStillTeams(
    teams: List<UnifiedTeam>,
    heldOrder: List<String>?,
): List<UnifiedTeam> {
    if (heldOrder == null) return teams
    val indexById = heldOrder.withIndex().associate { (index, id) -> id to index }
    return teams
        .withIndex()
        .sortedBy { (index, team) -> indexById[team.id] ?: (heldOrder.size + index) }
        .map { it.value }
}

fun buildUnifiedTeams(hosts: List<UnifiedHostEntry>): UnifiedTreeResult {
    val chiefs = HashSet<String>()
    val names = HashMap<String, String>()
    val openProjectsByHost = collectHostIndexes(hosts, chiefs, names)
    val foldedState = foldProjectGroups(hosts, openProjectsByHost)
    val remoteLeads = collectRemoteLeads(hosts, foldedState.copyToGroupKey)
    val places = collectPlaces(hosts, foldedState.groups)
    val allItems =
        collectAllUnifiedItems(hosts, chiefs, foldedState.copyToGroupKey, places, remoteLeads)

    return assembleTeamsResult(
        foldedGroups = foldedState.groups,
        allItems = allItems,
        names = names,
    )
}

private data class ProjectCopy(
    val host: UnifiedHostEntry,
    val hostIndex: Int,
    val project: ProjectInfo,
    val projectIndex: Int,
)

private data class FoldedGroup(
    val key: String,
    val copies: MutableList<ProjectCopy>,
    var rank: Int,
    val firstHostIndex: Int,
    val firstProjectIndex: Int,
)

private data class FoldedGroupsState(
    val groups: List<FoldedGroup>,
    val copyToGroupKey: Map<String, String>,
)

private data class RemoteLeadInfo(
    val lead: String?,
    val projectKey: String?,
)

private fun collectHostIndexes(
    hosts: List<UnifiedHostEntry>,
    chiefs: MutableSet<String>,
    names: MutableMap<String, String>,
): Map<String, Set<String>> {
    val openByHost = HashMap<String, Set<String>>(hosts.size)
    for (host in hosts) {
        val view = host.view ?: continue
        val openProjects = HashSet<String>()
        for (agent in view.inbox.agents) {
            agent.name?.let { names[agent.agentId] = it }
            if (agent.chief == true) chiefs.add(agent.agentId)
            val project = agent.project
            if (project != null && agent.snoozedUntil == null && agent.settledAt == null) {
                openProjects.add(project)
            }
        }
        for (worker in view.inbox.remoteAgents) {
            val workerName = worker.name
            if (workerName != null && worker.agentId !in names) names[worker.agentId] = workerName
        }
        openByHost[host.core] = openProjects
    }
    return openByHost
}

private fun foldProjectGroups(
    hosts: List<UnifiedHostEntry>,
    openProjectsByHost: Map<String, Set<String>>,
): FoldedGroupsState {
    val groups = mutableListOf<FoldedGroup>()
    val byFoldKey = HashMap<String, FoldedGroup>()
    val copyToGroupKey = HashMap<String, String>()

    hosts.forEachIndexed { hostIndex, host ->
        val view = host.view ?: return@forEachIndexed
        val openProjects = openProjectsByHost[host.core].orEmpty()
        view.workspace.shownProjects.forEachIndexed { projectIndex, project ->
            val shown =
                project.chief != null ||
                    project.chiefHome != null ||
                    (project.agents ?: 0L) > 0L ||
                    project.id in openProjects
            if (!shown) return@forEachIndexed

            val copy = ProjectCopy(host, hostIndex, project, projectIndex)
            val rank = projectStandingRank(project)
            val foldKey = project.foldKey
            val existing = foldKey?.let(byFoldKey::get)
            val copyKey = "${host.core}:${project.id}"
            if (existing != null) {
                existing.copies.add(copy)
                if (rank < existing.rank) existing.rank = rank
                copyToGroupKey[copyKey] = existing.key
            } else {
                val key = foldKey ?: copyKey
                val group = FoldedGroup(key, mutableListOf(copy), rank, hostIndex, projectIndex)
                groups.add(group)
                if (foldKey != null) byFoldKey[foldKey] = group
                copyToGroupKey[copyKey] = key
            }
        }
    }

    groups.sortWith(compareBy<FoldedGroup>({ it.rank }, { it.firstHostIndex }, { it.firstProjectIndex }))
    return FoldedGroupsState(groups = groups, copyToGroupKey = copyToGroupKey)
}

private fun pickPrimaryCopy(group: FoldedGroup): ProjectCopy {
    val owners = group.copies.filter { it.project.chief != null && it.project.chiefHome == null }
    if (owners.isNotEmpty()) {
        return owners.reduce { best, next ->
            if ((next.project.chiefCount ?: 0L) > (best.project.chiefCount ?: 0L)) next else best
        }
    }
    for (copy in group.copies) {
        val homeHost = copy.project.chiefHome?.host ?: continue
        val target = group.copies.firstOrNull { it.host.core == homeHost }
        if (target != null) return target
    }
    return group.copies.first()
}

private fun collectRemoteLeads(
    hosts: List<UnifiedHostEntry>,
    copyToGroupKey: Map<String, String>,
): Map<String, RemoteLeadInfo> {
    val result = HashMap<String, RemoteLeadInfo>()
    for (host in hosts) {
        val remoteAgents = host.view?.inbox?.remoteAgents ?: continue
        for (worker in remoteAgents) {
            if (worker.agentId in result) continue
            val projectKey = worker.project?.let { copyToGroupKey["${host.core}:$it"] }
            result[worker.agentId] = RemoteLeadInfo(lead = worker.lead, projectKey = projectKey)
        }
    }
    return result
}

private fun collectPlaces(
    hosts: List<UnifiedHostEntry>,
    groups: List<FoldedGroup>,
): Map<String, ProjectPlace> {
    val places = HashMap<String, ProjectPlace>()
    for (host in hosts) {
        host.view?.places?.forEach { (project, place) -> places["${host.core}:$project"] = place }
    }
    for (group in groups) {
        val primary = pickPrimaryCopy(group)
        places["${primary.host.core}:${primary.project.id}"]?.let { places[group.key] = it }
    }
    return places
}

private fun collectAllUnifiedItems(
    hosts: List<UnifiedHostEntry>,
    chiefs: Set<String>,
    copyToGroupKey: Map<String, String>,
    places: Map<String, ProjectPlace>,
    remoteLeads: Map<String, RemoteLeadInfo>,
): List<UnifiedItem> {
    val allItems = mutableListOf<UnifiedItem>()
    val seen = HashSet<String>()
    appendLocalAgents(hosts, chiefs, copyToGroupKey, places, remoteLeads, seen, allItems)
    appendRemoteAgents(hosts, chiefs, copyToGroupKey, places, seen, allItems)
    return allItems
}

private fun appendLocalAgents(
    hosts: List<UnifiedHostEntry>,
    chiefs: Set<String>,
    copyToGroupKey: Map<String, String>,
    places: Map<String, ProjectPlace>,
    remoteLeads: Map<String, RemoteLeadInfo>,
    seen: MutableSet<String>,
    out: MutableList<UnifiedItem>,
) {
    for (host in hosts) {
        val agents = host.view?.inbox?.agents ?: continue
        for (shown in agents) {
            if (shown.chief == true || !seen.add(shown.agentId)) continue
            val remote = remoteLeads[shown.agentId]
            val rawLead = shown.lead ?: remote?.lead
            val groupKey = shown.project?.let { copyToGroupKey["${host.core}:$it"] } ?: remote?.projectKey
            val place =
                groupKey?.let(places::get)
                    ?: shown.project?.let { places["${host.core}:$it"] }
                    ?: shown.projectName?.let(::ProjectPlace)
            out.add(
                UnifiedItem(
                    id = shown.agentId,
                    host = host,
                    lead = rawLead?.takeIf { it !in chiefs },
                    project = groupKey,
                    place = place,
                    snoozed = shown.snoozedUntil != null,
                    away = shown.snoozedUntil != null || shown.settledAt != null,
                    chiefLed = rawLead != null && rawLead in chiefs,
                    startedAt = shown.startedAt,
                    agent = shown,
                ),
            )
        }
    }
}

private fun appendRemoteAgents(
    hosts: List<UnifiedHostEntry>,
    chiefs: Set<String>,
    copyToGroupKey: Map<String, String>,
    places: Map<String, ProjectPlace>,
    seen: MutableSet<String>,
    out: MutableList<UnifiedItem>,
) {
    for (host in hosts) {
        val workers = host.view?.inbox?.remoteAgents ?: continue
        for (worker in workers) {
            if (!worker.reachable || !seen.add(worker.agentId)) continue
            val rawLead = worker.lead
            val groupKey = worker.project?.let { copyToGroupKey["${host.core}:$it"] }
            val place =
                groupKey?.let(places::get)
                    ?: worker.project?.let { places["${host.core}:$it"] }
                    ?: worker.projectName?.let(::ProjectPlace)
            out.add(
                UnifiedItem(
                    id = worker.agentId,
                    host = host,
                    lead = rawLead?.takeIf { it !in chiefs },
                    project = groupKey,
                    place = place,
                    snoozed = worker.snoozedUntil != null,
                    away = worker.snoozedUntil != null || worker.settledAt != null,
                    chiefLed = rawLead != null && rawLead in chiefs,
                    startedAt = worker.startedAt,
                    worker = worker,
                ),
            )
        }
    }
}

private fun assembleTeamsResult(
    foldedGroups: List<FoldedGroup>,
    allItems: List<UnifiedItem>,
    names: Map<String, String>,
): UnifiedTreeResult {
    val leading = ancestorsAbove(allItems.map { it.asLeaf() }, allItems.filterNot { it.away }.map { it.id })
    val main = allItems.filter { !it.away || it.id in leading }
    val snoozed = allItems.filter { it.snoozed && it.id !in leading }
    val blockedIds =
        main.filter { it.agent?.group == AgentGroup.BLOCKED || it.worker?.group == AgentGroup.BLOCKED }
            .mapTo(HashSet()) { it.id }
    val needingAbove = ancestorsAbove(main.map { it.asLeaf() }, blockedIds)

    val chiefInputs =
        foldedGroups.map { group ->
            val primary = pickPrimaryCopy(group)
            val chief =
                primary.host.view?.inbox?.agents?.firstOrNull {
                    it.chief == true && it.project == primary.project.id
                }
            ChiefTreeInput(
                id = group.key,
                host = primary.host,
                project = primary.project,
                chief = chief,
                projectKey = group.key,
            )
        }
    val distinctProjects = HashSet<String>()
    foldedGroups.forEach { distinctProjects.add(it.key) }
    main.forEach { item ->
        val key = item.project ?: item.place?.name
        if (!key.isNullOrBlank()) distinctProjects.add(key)
    }

    val teams = buildGlobalTeams(chiefInputs, main)
    return UnifiedTreeResult(
        teams = teams,
        snoozed = snoozed,
        names = names,
        needingAbove = needingAbove,
        needsYouAgentIds = blockedIds,
        multiProject = distinctProjects.size > 1,
    )
}
