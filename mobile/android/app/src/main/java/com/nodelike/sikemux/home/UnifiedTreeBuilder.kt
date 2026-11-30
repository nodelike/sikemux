package com.nodelike.sikemux.home

import androidx.compose.runtime.Immutable
import com.nodelike.sikemux.core.AgentGroup
import com.nodelike.sikemux.core.AgentShown
import com.nodelike.sikemux.core.ProjectInfo
import com.nodelike.sikemux.core.ProjectStanding
import com.nodelike.sikemux.core.RemoteAgent

@Immutable
data class UnifiedItem(
    val id: String,
    val host: UnifiedHostEntry,
    val lead: String? = null,
    val project: String? = null,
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
)

fun projectStandingRank(project: ProjectInfo): Int =
    when (project.standing) {
        ProjectStanding.NEEDS_YOU -> 0
        ProjectStanding.AT_WORK -> 1
        ProjectStanding.AT_REST, ProjectStanding.UNKNOWN, null -> 2
    }

fun shouldShowHostTag(
    hostCount: Int,
    rowHostCore: String,
    teamHostCore: String? = null,
): Boolean = hostCount > 1 && (teamHostCore == null || rowHostCore != teamHostCore)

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
    val allItems = collectAllUnifiedItems(hosts, chiefs, foldedState.copyToGroupKey, remoteLeads)

    return assembleTeamsResult(
        hosts = hosts,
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
    val byIdentity = HashMap<String, FoldedGroup>()
    val copyToGroupKey = HashMap<String, String>()

    hosts.forEachIndexed { hostIndex, host ->
        val view = host.view ?: return@forEachIndexed
        val openProjects = openProjectsByHost[host.core].orEmpty()
        view.workspace.projects.forEachIndexed { projectIndex, project ->
            val shown =
                project.chief != null ||
                    project.chiefHome != null ||
                    (project.agents ?: 0L) > 0L ||
                    project.id in openProjects
            if (!shown) return@forEachIndexed

            val copy = ProjectCopy(host, hostIndex, project, projectIndex)
            val rank = projectStandingRank(project)
            val identity = project.identity
            val existing = identity?.let(byIdentity::get)
            val copyKey = "${host.core}:${project.id}"
            if (existing != null) {
                existing.copies.add(copy)
                if (rank < existing.rank) existing.rank = rank
                copyToGroupKey[copyKey] = existing.key
            } else {
                val key = if (identity != null) "id:$identity" else copyKey
                val group = FoldedGroup(key, mutableListOf(copy), rank, hostIndex, projectIndex)
                groups.add(group)
                if (identity != null) byIdentity[identity] = group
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

private fun collectAllUnifiedItems(
    hosts: List<UnifiedHostEntry>,
    chiefs: Set<String>,
    copyToGroupKey: Map<String, String>,
    remoteLeads: Map<String, RemoteLeadInfo>,
): List<UnifiedItem> {
    val allItems = mutableListOf<UnifiedItem>()
    val seen = HashSet<String>()
    appendLocalAgents(hosts, chiefs, copyToGroupKey, remoteLeads, seen, allItems)
    appendRemoteAgents(hosts, chiefs, copyToGroupKey, seen, allItems)
    return allItems
}

private fun appendLocalAgents(
    hosts: List<UnifiedHostEntry>,
    chiefs: Set<String>,
    copyToGroupKey: Map<String, String>,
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
            out.add(
                UnifiedItem(
                    id = shown.agentId,
                    host = host,
                    lead = rawLead?.takeIf { it !in chiefs },
                    project = groupKey,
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
    seen: MutableSet<String>,
    out: MutableList<UnifiedItem>,
) {
    for (host in hosts) {
        val workers = host.view?.inbox?.remoteAgents ?: continue
        for (worker in workers) {
            if (!seen.add(worker.agentId)) continue
            val rawLead = worker.lead
            out.add(
                UnifiedItem(
                    id = worker.agentId,
                    host = host,
                    lead = rawLead?.takeIf { it !in chiefs },
                    project = worker.project?.let { copyToGroupKey["${host.core}:$it"] },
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
    hosts: List<UnifiedHostEntry>,
    foldedGroups: List<FoldedGroup>,
    allItems: List<UnifiedItem>,
    names: Map<String, String>,
): UnifiedTreeResult {
    val leading = ancestorsAbove(allItems.map { it.asLeaf() }, allItems.filterNot { it.away }.map { it.id })
    val main = allItems.filter { !it.away || it.id in leading }
    val snoozed = allItems.filter { it.snoozed && it.id !in leading }
    val blockedIds = main.filter { it.agent?.group == AgentGroup.BLOCKED }.mapTo(HashSet()) { it.id }
    val needingAbove = ancestorsAbove(main.map { it.asLeaf() }, blockedIds)

    val hostIndexOf = hosts.withIndex().associate { (index, host) -> host.core to index }
    val byId = main.associateBy { it.id }
    val tops = topOfTree(main.map { it.asLeaf() })
    val placedGroups = foldedGroups.mapTo(HashSet()) { it.key }
    val groupedByTeam = HashMap<String, MutableMap<Int, MutableList<UnifiedItem>>>()
    val looseByHost = HashMap<Int, MutableList<UnifiedItem>>()

    for (item in main) {
        val groupKey = byId[tops[item.id]]?.project
        val hostIdx = hostIndexOf[item.host.core] ?: 0
        if (groupKey != null && groupKey in placedGroups) {
            groupedByTeam.getOrPut(groupKey) { HashMap() }.getOrPut(hostIdx) { mutableListOf() }.add(item)
        } else {
            looseByHost.getOrPut(hostIdx) { mutableListOf() }.add(item)
        }
    }

    val teams =
        foldedGroups.map { group ->
            val primary = pickPrimaryCopy(group)
            val chief =
                primary.host.view?.inbox?.agents?.firstOrNull {
                    it.chief == true && it.project == primary.project.id
                }
            UnifiedTeam(
                id = group.key,
                host = primary.host,
                project = primary.project,
                chief = chief,
                items = mergePerHost(groupedByTeam[group.key]),
            )
        }.toMutableList()

    val loose = mergePerHost(looseByHost)
    if (loose.isNotEmpty()) teams.add(UnifiedTeam(id = "", items = loose))

    return UnifiedTreeResult(teams, snoozed, names, needingAbove, blockedIds)
}

private fun mergePerHost(perHost: Map<Int, List<UnifiedItem>>?): List<UnifiedItem> {
    if (perHost.isNullOrEmpty()) return emptyList()
    return mergeHostLists(perHost.entries.sortedBy { it.key }.map { it.value })
}

private fun mergeHostLists(lists: List<List<UnifiedItem>>): List<UnifiedItem> {
    if (lists.size <= 1) return lists.firstOrNull().orEmpty()
    val queues =
        lists.map { list ->
            val groups = ArrayDeque<MutableList<UnifiedItem>>()
            for (item in list) {
                val last = groups.lastOrNull()
                if (last != null && item.lead != null && last.any { it.id == item.lead }) {
                    last.add(item)
                } else {
                    groups.addLast(mutableListOf(item))
                }
            }
            groups
        }

    val merged = mutableListOf<UnifiedItem>()
    while (true) {
        var bestIndex = -1
        var bestStart = Long.MAX_VALUE
        for (i in queues.indices) {
            val head = queues[i].firstOrNull()?.firstOrNull() ?: continue
            val start = head.startedAt ?: Long.MAX_VALUE
            if (bestIndex == -1 || start < bestStart) {
                bestIndex = i
                bestStart = start
            }
        }
        if (bestIndex == -1) return merged
        merged.addAll(queues[bestIndex].removeFirst())
    }
}
