package com.nodelike.sikemux.home

import com.nodelike.sikemux.asks.isSnoozed
import com.nodelike.sikemux.core.AgentShown
import com.nodelike.sikemux.core.DeviceAccess
import com.nodelike.sikemux.core.HostJoinState
import com.nodelike.sikemux.core.HostPhase

fun countActiveAgents(
    hostEntries: List<UnifiedHostEntry>,
    activeEntry: UnifiedHostEntry?,
    selectedProject: SidebarProject?,
): Int {
    if (activeEntry != null) {
        val view = activeEntry.view ?: return 0
        val projectId = selectedProject?.primaryProject?.id
        return view.inbox.agents.count { agent ->
            isOpenWorkerAgent(agent) && (projectId == null || agent.project == projectId)
        }
    }
    val seen = HashSet<String>()
    for (host in hostEntries) {
        val agents = host.view?.inbox?.agents.orEmpty()
        val allowedIds = selectedProject?.projectIdsByCore?.get(host.core)
        for (agent in agents) {
            val inProject = selectedProject == null || (allowedIds != null && agent.project in allowedIds)
            if (isOpenWorkerAgent(agent) && inProject) seen.add(agent.agentId)
        }
    }
    return seen.size
}

fun asksHostEntries(hostEntries: List<UnifiedHostEntry>): List<UnifiedHostEntry> {
    if (hostEntries.size <= 1) return hostEntries
    val reached = hostEntries.filter { it.snapshot.phase !is HostPhase.Offline }
    return reached.ifEmpty { hostEntries }
}

fun nextHostSnoozeExpiryMs(
    hostEntries: List<UnifiedHostEntry>,
    activeEntry: UnifiedHostEntry?,
    nowMs: Long = System.currentTimeMillis(),
): Long? {
    val targets = if (activeEntry != null) listOf(activeEntry) else asksHostEntries(hostEntries)
    return targets
        .asSequence()
        .flatMap { it.view?.calls.orEmpty().asSequence() }
        .filter { it.isSnoozed(nowMs) }
        .mapNotNull { it.snoozedUntil }
        .minOrNull()
}

fun countPendingAsks(
    hostEntries: List<UnifiedHostEntry>,
    activeEntry: UnifiedHostEntry?,
    selectedProject: SidebarProject?,
    nowMs: Long = System.currentTimeMillis(),
): Int {
    if (activeEntry != null) {
        val view = activeEntry.view ?: return 0
        val project = selectedProject?.primaryProject
        if (project == null) return openCallsOf(view, nowMs).size
        return if (view.calls != null) {
            openCallsOf(view, nowMs).count { it.project == project.path || it.project == project.id }
        } else {
            project.calls?.toInt() ?: 0
        }
    }
    val targets = asksHostEntries(hostEntries)
    if (selectedProject == null) {
        return targets.sumOf { openCallsOf(it.view, nowMs).size }
    }
    return targets.sumOf { host ->
        val paths = selectedProject.pathsByCore[host.core].orEmpty()
        val ids = selectedProject.projectIdsByCore[host.core].orEmpty()
        if (paths.isEmpty() && ids.isEmpty()) {
            0
        } else {
            openCallsOf(host.view, nowMs).count { it.project in paths || it.project in ids }
        }
    }
}

fun countSidebarArtifacts(
    hostEntries: List<UnifiedHostEntry>,
    activeEntry: UnifiedHostEntry?,
    artifactRefs: List<SidebarArtifactRef>,
): Int {
    if (activeEntry != null) {
        return artifactRefs.count { it.core == activeEntry.core }
    }
    val cores = hostEntries.mapTo(HashSet()) { it.core }
    return artifactRefs
        .asSequence()
        .filter { it.core in cores }
        .map { "${it.core}:${it.id}" }
        .distinct()
        .count()
}

fun buildSidebarHosts(
    hostEntries: List<UnifiedHostEntry>,
    unpaired: List<AccountHostInfo>,
    joinStates: Map<String, HostJoinState>,
    selectedCore: String?,
): List<SidebarHost> {
    val rows = mutableListOf<Pair<SidebarHost, Int>>()
    hostEntries.forEach { host ->
        val dotState =
            when {
                host.showOnline -> SidebarHostDot.Online
                host.connecting -> SidebarHostDot.Connecting
                else -> SidebarHostDot.Offline
            }
        val agentCount = host.view?.inbox?.agents?.count(::isOpenWorkerAgent) ?: 0
        rows.add(
            SidebarHost(
                core = host.core,
                name = host.name,
                hostKind = host.hostKind,
                dotState = dotState,
                agentCount = agentCount,
                selected = selectedCore == host.core,
            ) to rows.size,
        )
    }
    unpaired.forEach { host ->
        val joining = joinStates[host.key] is HostJoinState.Joining
        rows.add(
            SidebarHost(
                core = host.key,
                name = host.name,
                hostKind = host.hostKind,
                dotState = if (joining) SidebarHostDot.Connecting else SidebarHostDot.Offline,
                agentCount = 0,
                selected = selectedCore == host.key,
            ) to rows.size,
        )
    }
    return rows.sortedWith(compareBy({ it.first.dotState.sortOrder }, { it.second })).map { it.first }
}

fun buildSidebarSearchAgents(
    hostEntries: List<UnifiedHostEntry>,
    activeEntry: UnifiedHostEntry?,
): List<SidebarSearchAgent> {
    val targets = if (activeEntry != null) listOf(activeEntry) else hostEntries
    val seen = HashSet<String>()
    val results = mutableListOf<SidebarSearchAgent>()
    for (host in targets) {
        val view = host.view ?: continue
        val projectNames = view.workspace.projects.associate { it.id to it.name }
        for (agent in view.inbox.agents) {
            val active = agent.snoozedUntil == null && agent.settledAt == null && agent.session == null
            val dedupeKey = "${host.core}:${agent.agentId}"
            if (active && seen.add(dedupeKey)) {
                val isChief = agent.chief == true
                results.add(
                    SidebarSearchAgent(
                        core = host.core,
                        agentId = agent.agentId,
                        title = if (isChief) CHIEF_ROLE else agent.title,
                        name = if (isChief) (agent.name ?: "Chief") else agent.name.orEmpty(),
                        provider = agent.cli,
                        chief = isChief,
                        projectName = agent.project?.let(projectNames::get),
                        turn = agent.turn,
                        group = agent.group,
                    ),
                )
            }
        }
    }
    return results
}

fun buildSidebarSearchRecents(
    hostEntries: List<UnifiedHostEntry>,
    activeEntry: UnifiedHostEntry?,
): List<SidebarSearchRecent> {
    val targets = if (activeEntry != null) listOf(activeEntry) else hostEntries
    val results = mutableListOf<SidebarSearchRecent>()
    for (host in targets) {
        val view = host.view ?: continue
        val projectNames = view.workspace.projects.associate { it.id to it.name }
        val fullAccess = host.device.access == DeviceAccess.FULL
        for (chat in view.recent) {
            if (chat.agentId != null) continue
            results.add(
                SidebarSearchRecent(
                    core = host.core,
                    hostName = host.name,
                    fullAccess = fullAccess,
                    chatId = chat.id,
                    title = chat.title,
                    provider = chat.provider,
                    projectName = chat.project?.let(projectNames::get),
                    activeAt = chat.activeAt,
                ),
            )
        }
    }
    return results.sortedByDescending { it.activeAt }
}

internal fun isOpenWorkerAgent(agent: AgentShown): Boolean =
    agent.chief != true && agent.snoozedUntil == null && agent.settledAt == null
