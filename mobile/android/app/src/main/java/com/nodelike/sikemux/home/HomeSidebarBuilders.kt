package com.nodelike.sikemux.home

import com.nodelike.sikemux.auth.ServerReach
import com.nodelike.sikemux.auth.ServerSummary
import com.nodelike.sikemux.auth.reach
import com.nodelike.sikemux.core.AgentGroup
import com.nodelike.sikemux.core.AgentShown
import com.nodelike.sikemux.core.DeviceView
import com.nodelike.sikemux.core.ProjectInfo
import com.nodelike.sikemux.core.ProjectOrg
import com.nodelike.sikemux.core.ProjectStanding
import com.nodelike.sikemux.core.TurnPhase
import com.nodelike.sikemux.core.betterOrg
import com.nodelike.sikemux.core.foldKey
import com.nodelike.sikemux.core.orgOf
import com.nodelike.sikemux.core.shownProjects
import com.nodelike.sikemux.design.PhoneIcons
import java.util.Locale

private const val MAX_CREW_MARKS = 3

fun buildSidebarProjects(
    hostEntries: List<UnifiedHostEntry>,
    activeEntry: UnifiedHostEntry?,
    artifactRefs: List<SidebarArtifactRef>,
): List<SidebarProject> {
    if (activeEntry != null) {
        return singleHostSidebarProjects(activeEntry, artifactRefs)
    }
    return unifiedSidebarProjects(hostEntries, artifactRefs)
}

/** Marks the projects whose every host is on a company server that can't be reached. */
internal fun List<SidebarProject>.markLastSynced(
    hostEntries: List<UnifiedHostEntry>,
    servers: List<ServerSummary>,
): List<SidebarProject> {
    val unreachable =
        servers.filter { !it.isCloud && it.reach == ServerReach.Unreachable }.mapTo(HashSet(), ServerSummary::id)
    if (unreachable.isEmpty()) return this
    val cut = hostEntries.filter { it.device.owningServerId in unreachable }.mapTo(HashSet(), UnifiedHostEntry::core)
    return map { if (cut.containsAll(it.pathsByCore.keys)) it.copy(lastSynced = true) else it }
}

private fun singleHostSidebarProjects(
    entry: UnifiedHostEntry,
    artifactRefs: List<SidebarArtifactRef>,
): List<SidebarProject> {
    val view = entry.view ?: return emptyList()
    val hostArtifacts = artifactRefs.filter { it.core == entry.core }
    val calls = openCallsOf(view)
    return view.workspace.shownProjects.map { project ->
        val openAgents = view.inbox.agents.filter { isOpenWorkerAgent(it) && it.project == project.id }
        val count = maxOf(openAgents.size, project.agents?.toInt()?.coerceAtLeast(0) ?: 0)
        val asksCount =
            if (view.calls != null) {
                calls.count { it.project == project.path || it.project == project.id }
            } else {
                project.calls?.toInt() ?: 0
            }
        val artifactsCount =
            hostArtifacts.count { item ->
                val proj = item.project
                proj != null && (proj == project.path || proj == project.id)
            }
        SidebarProject(
            key = project.id,
            name = project.name,
            org = view.workspace.orgOf(project),
            agentCount = count,
            asksCount = asksCount,
            artifactsCount = artifactsCount,
            crew = distinctCrewMarks(openAgents),
            standing = resolveProjectStanding(project.standing, asksCount, openAgents),
            pathsByCore = mapOf(entry.core to setOf(project.path)),
            projectIdsByCore = mapOf(entry.core to setOf(project.id)),
            primaryProject = project,
        )
    }
}

private data class FoldedSidebarGroup(
    val key: String,
    var name: String,
    var org: ProjectOrg?,
    var primaryChiefCount: Long,
    var hasPrimaryOwner: Boolean,
    var primaryProject: ProjectInfo,
    val pathsByCore: MutableMap<String, MutableSet<String>>,
    val projectIdsByCore: MutableMap<String, MutableSet<String>>,
    val openAgentIds: MutableSet<String>,
    val openAgents: MutableList<AgentShown>,
    var fallbackAgentCount: Int,
    var hasNeedsYou: Boolean,
    var hasWorking: Boolean,
)

/** Each host's projects in the order its core sent them, one host after another, as the Mac's rail lists them. */
private fun unifiedSidebarProjects(
    hosts: List<UnifiedHostEntry>,
    artifactRefs: List<SidebarArtifactRef>,
): List<SidebarProject> {
    val groups = mutableListOf<FoldedSidebarGroup>()
    val byFoldKey = HashMap<String, FoldedSidebarGroup>()

    hosts.forEach { host ->
        val view = host.view ?: return@forEach
        val openByProject = openAgentsByProject(view)
        view.workspace.shownProjects.forEach { project ->
            val projectAgents = openByProject[project.id].orEmpty()
            mergeUnifiedProject(
                groups = groups,
                byFoldKey = byFoldKey,
                hostCore = host.core,
                project = project,
                org = view.workspace.orgOf(project),
                projectAgents = projectAgents,
            )
        }
    }

    return groups.map { group -> buildUnifiedSidebarProject(group, hosts, artifactRefs) }
}

private fun mergeUnifiedProject(
    groups: MutableList<FoldedSidebarGroup>,
    byFoldKey: HashMap<String, FoldedSidebarGroup>,
    hostCore: String,
    project: ProjectInfo,
    org: ProjectOrg?,
    projectAgents: List<AgentShown>,
) {
    val foldKey = project.foldKey
    val existing = foldKey?.let(byFoldKey::get)
    val isOwner = project.chief != null && project.chiefHome == null
    val chiefCount = project.chiefCount ?: 0L
    val needsYou = project.standing == ProjectStanding.NEEDS_YOU
    val working = project.standing == ProjectStanding.AT_WORK

    if (existing != null) {
        if (isOwner && (!existing.hasPrimaryOwner || chiefCount > existing.primaryChiefCount)) {
            existing.name = project.name
            existing.primaryProject = project
            existing.primaryChiefCount = chiefCount
            existing.hasPrimaryOwner = true
        }
        existing.org = betterOrg(existing.org, org)
        existing.pathsByCore.getOrPut(hostCore) { LinkedHashSet() }.add(project.path)
        existing.projectIdsByCore.getOrPut(hostCore) { LinkedHashSet() }.add(project.id)
        existing.openAgentIds.addAll(projectAgents.map { it.agentId })
        existing.openAgents.addAll(projectAgents)
        existing.fallbackAgentCount = maxOf(existing.fallbackAgentCount, project.agents?.toInt() ?: 0)
        existing.hasNeedsYou = existing.hasNeedsYou || needsYou
        existing.hasWorking = existing.hasWorking || working
    } else {
        val key = foldKey ?: "$hostCore:${project.id}"
        val group =
            FoldedSidebarGroup(
                key = key,
                name = project.name,
                org = org,
                primaryChiefCount = chiefCount,
                hasPrimaryOwner = isOwner,
                primaryProject = project,
                pathsByCore = mutableMapOf(hostCore to linkedSetOf(project.path)),
                projectIdsByCore = mutableMapOf(hostCore to linkedSetOf(project.id)),
                openAgentIds = projectAgents.mapTo(LinkedHashSet()) { it.agentId },
                openAgents = projectAgents.toMutableList(),
                fallbackAgentCount = project.agents?.toInt() ?: 0,
                hasNeedsYou = needsYou,
                hasWorking = working,
            )
        groups.add(group)
        if (foldKey != null) byFoldKey[foldKey] = group
    }
}

private fun buildUnifiedSidebarProject(
    group: FoldedSidebarGroup,
    hosts: List<UnifiedHostEntry>,
    artifactRefs: List<SidebarArtifactRef>,
): SidebarProject {
    val asksHosts = asksHostEntries(hosts)
    val asksCount =
        asksHosts.sumOf { host ->
            val paths = group.pathsByCore[host.core].orEmpty()
            val ids = group.projectIdsByCore[host.core].orEmpty()
            if (paths.isEmpty() && ids.isEmpty()) {
                0
            } else {
                openCallsOf(host.view).count { it.project in paths || it.project in ids }
            }
        }
    val artifactKeys = HashSet<String>()
    for (ref in artifactRefs) {
        val proj = ref.project ?: continue
        val paths = group.pathsByCore[ref.core].orEmpty()
        val ids = group.projectIdsByCore[ref.core].orEmpty()
        if (proj in paths || proj in ids) {
            artifactKeys.add("${ref.core}:${ref.id}")
        }
    }
    val combinedStanding =
        when {
            group.hasNeedsYou -> ProjectStanding.NEEDS_YOU
            group.hasWorking -> ProjectStanding.AT_WORK
            else -> null
        }
    return SidebarProject(
        key = group.key,
        name = group.name,
        org = group.org,
        agentCount = maxOf(group.openAgentIds.size, group.fallbackAgentCount).coerceAtLeast(0),
        asksCount = asksCount,
        artifactsCount = artifactKeys.size,
        crew = distinctCrewMarks(group.openAgents),
        standing = resolveProjectStanding(combinedStanding, asksCount, group.openAgents),
        pathsByCore = group.pathsByCore.mapValues { (_, paths) -> paths.toSet() },
        projectIdsByCore = group.projectIdsByCore.mapValues { (_, ids) -> ids.toSet() },
        primaryProject = group.primaryProject,
    )
}

private fun openAgentsByProject(view: DeviceView): Map<String, MutableList<AgentShown>> {
    val map = HashMap<String, MutableList<AgentShown>>()
    for (agent in view.inbox.agents) {
        val projectId = agent.project
        if (isOpenWorkerAgent(agent) && projectId != null) {
            map.getOrPut(projectId) { mutableListOf() }.add(agent)
        }
    }
    return map
}

private fun distinctCrewMarks(agents: List<AgentShown>): List<String> {
    val seen = HashSet<String>()
    return agents
        .asSequence()
        .filter { agent ->
            val key = agent.cli.trim().lowercase(Locale.US)
            key.isNotEmpty() && PhoneIcons.agentMark(key) != null && seen.add(key)
        }
        .map { it.cli }
        .take(MAX_CREW_MARKS)
        .toList()
}

private fun resolveProjectStanding(
    projectStanding: ProjectStanding?,
    asksCount: Int,
    agents: List<AgentShown>,
): ProjectSidebarStanding {
    val hasBlocked =
        asksCount > 0 || projectStanding == ProjectStanding.NEEDS_YOU ||
            agents.any { it.group == AgentGroup.BLOCKED || it.turn?.state == TurnPhase.NEEDS_YOU }
    if (hasBlocked) return ProjectSidebarStanding.NeedsYou(maxOf(asksCount, 1))

    val isWorking =
        projectStanding == ProjectStanding.AT_WORK ||
            agents.any {
                it.group == AgentGroup.WORKING ||
                    it.turn?.state == TurnPhase.WORKING ||
                    it.turn?.state == TurnPhase.WAITING
            }
    if (isWorking) return ProjectSidebarStanding.Working

    val hasDone =
        agents.any {
            it.group == AgentGroup.DONE ||
                (it.turn?.state == TurnPhase.DONE && it.turn.seen != true) ||
                it.unread
        }
    return if (hasDone) ProjectSidebarStanding.Done else ProjectSidebarStanding.Quiet
}
