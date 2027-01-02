package com.nodelike.sikemux.home

import androidx.compose.animation.Crossfade
import androidx.compose.animation.core.snap
import androidx.compose.animation.core.tween
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.asks.CallWords
import com.nodelike.sikemux.core.AccountHostDescriptor
import com.nodelike.sikemux.core.HostJoinState
import com.nodelike.sikemux.core.HostJoins
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.formatAgeShort
import com.nodelike.sikemux.design.ActionButton
import com.nodelike.sikemux.design.ListRow
import com.nodelike.sikemux.design.LocalBottomBarClearance
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxMotion
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.WorkingSquares
import com.nodelike.sikemux.design.rememberMinuteClockMs
import com.nodelike.sikemux.haptics.LocalHaptics
import kotlinx.coroutines.launch

@Composable
fun UnifiedHome(
    hosts: List<UnifiedHostEntry>,
    unpaired: List<AccountHostInfo>,
    joinStates: Map<String, HostJoinState>,
    hub: Hub,
    hostJoins: HostJoins?,
    foldedStore: FoldedGroupsStore,
    toast: AwayToastController,
    callbacks: HomeCallbacks,
    modifier: Modifier = Modifier,
    activeTab: HomeTab = HomeTab.Agents,
    selectedProject: SidebarProject? = null,
    asksTabContent: (@Composable (hosts: List<UnifiedHostEntry>, scope: SidebarProject?) -> Unit)? = null,
    artifactsTabContent: (@Composable (hosts: List<UnifiedHostEntry>, scope: SidebarProject?) -> Unit)? = null,
) {
    val scope = rememberCoroutineScope()
    val nowMs = rememberMinuteClockMs()
    val reduced = SikemuxTheme.reducedMotion
    var refreshing by remember { mutableStateOf(false) }

    val rawTree = remember(hosts) { buildUnifiedTeams(hosts) }
    val treeResult = remember(rawTree, selectedProject) { filterUnifiedTree(rawTree, selectedProject) }
    val recentItems = remember(hosts, selectedProject) { collectUnifiedRecent(hosts, selectedProject) }
    val reachState = remember(hosts, unpaired, joinStates) { resolveUnifiedReachState(hosts, unpaired, joinStates) }
    val emptyAgents = if (selectedProject != null) "No agents in ${selectedProject.name}." else "No agents running."

    fun triggerRefresh() {
        refreshing = true
        retryAllHosts(hosts, unpaired, joinStates, hub, hostJoins)
        callbacks.onRetryAccountHosts()
        scope.launch {
            hub.reloadDevices()
            refreshing = false
        }
    }

    Crossfade(
        targetState = activeTab,
        animationSpec = if (reduced) snap() else tween(SikemuxMotion.DUR_1_MS),
        label = "unifiedTab",
        modifier = modifier.fillMaxSize(),
    ) { tab ->
        when (tab) {
            HomeTab.Agents ->
                UnifiedAgentsPage(
                    reachState = reachState,
                    treeResult = treeResult,
                    mixedProjects = selectedProject == null,
                    emptyText = emptyAgents,
                    recentItems = recentItems,
                    hub = hub,
                    foldedStore = foldedStore,
                    toast = toast,
                    nowMs = nowMs,
                    refreshing = refreshing,
                    onRefresh = ::triggerRefresh,
                    onOpenChat = { c, a -> callbacks.onOpenChat(c, a, null) },
                    onOpenTerminal = callbacks.onOpenTerminal,
                )
            HomeTab.Asks -> {
                if (asksTabContent != null) {
                    asksTabContent(hosts, selectedProject)
                } else {
                    DefaultUnifiedAsksTab(
                        hosts = hosts,
                        selectedProject = selectedProject,
                        nowMs = nowMs,
                        onOpenAsk = callbacks.onOpenAsk,
                    )
                }
            }
            HomeTab.Artifacts -> {
                if (artifactsTabContent != null) {
                    artifactsTabContent(hosts, selectedProject)
                } else {
                    HomeEmptyState(icon = PhoneIcons.Presentation, text = "No artifacts yet.")
                }
            }
        }
    }
}

private fun filterUnifiedTree(
    tree: UnifiedTreeResult,
    selected: SidebarProject?,
): UnifiedTreeResult {
    if (selected == null) return tree
    val filteredTeams =
        tree.teams.mapNotNull { team ->
            if (team.id == selected.key) {
                team
            } else if (team.project != null) {
                val ids = selected.projectIdsByCore[team.host?.core].orEmpty()
                if (team.project.id in ids) team else null
            } else {
                val kept = team.items.filter { itemMatchesProject(it, selected) }
                if (kept.isEmpty()) null else team.copy(items = kept)
            }
        }
    val filteredSnoozed = tree.snoozed.filter { itemMatchesProject(it, selected) }
    return tree.copy(
        teams = filteredTeams,
        snoozed = filteredSnoozed,
        multiProject = false,
    )
}

private fun itemMatchesProject(
    item: UnifiedItem,
    selected: SidebarProject,
): Boolean {
    if (item.project == selected.key) return true
    val allowedIds = selected.projectIdsByCore[item.host.core].orEmpty()
    val rawProjectId = item.agent?.project ?: item.worker?.project
    return rawProjectId != null && rawProjectId in allowedIds
}

private enum class UnifiedReachState {
    Ready,
    AllOffline,
    Connecting,
}

private fun resolveUnifiedReachState(
    hosts: List<UnifiedHostEntry>,
    unpaired: List<AccountHostInfo>,
    joinStates: Map<String, HostJoinState>,
): UnifiedReachState {
    if (hosts.any { it.view != null }) return UnifiedReachState.Ready
    val anyConnecting =
        hosts.any { it.connecting } || unpaired.any { joinStates[it.key] is HostJoinState.Joining }
    val allOffline =
        hosts.all { !it.showOnline && !it.connecting } &&
            unpaired.none { joinStates[it.key] is HostJoinState.Joining }
    return when {
        allOffline -> UnifiedReachState.AllOffline
        anyConnecting -> UnifiedReachState.Connecting
        else -> UnifiedReachState.Ready
    }
}

private fun retryAllHosts(
    hosts: List<UnifiedHostEntry>,
    unpaired: List<AccountHostInfo>,
    joinStates: Map<String, HostJoinState>,
    hub: Hub,
    hostJoins: HostJoins?,
) {
    hosts.forEach { hub.retry(it.core) }
    unpaired.forEach { host ->
        if (joinStates[host.key] !is HostJoinState.Joining) {
            hostJoins?.retry(AccountHostDescriptor(key = host.key, name = host.name))
        }
    }
}

@Composable
private fun UnifiedAgentsPage(
    reachState: UnifiedReachState,
    treeResult: UnifiedTreeResult,
    mixedProjects: Boolean,
    emptyText: String,
    recentItems: List<RecentFeedItem>,
    hub: Hub,
    foldedStore: FoldedGroupsStore,
    toast: AwayToastController,
    nowMs: Long,
    refreshing: Boolean,
    onRefresh: () -> Unit,
    onOpenChat: (core: String, agentId: String) -> Unit,
    onOpenTerminal: (core: String, session: Long, title: String) -> Unit,
) {
    val haptics = LocalHaptics.current
    val phoneOffline by hub.phoneOffline.collectAsState()
    when (reachState) {
        UnifiedReachState.AllOffline ->
            HomePromptState(
                icon = PhoneIcons.Laptop,
                title = if (phoneOffline) "This phone is offline" else "Can't reach your hosts",
                body =
                    if (phoneOffline) {
                        "Connect to Wi-Fi or cellular to reach your hosts."
                    } else {
                        "They may be asleep, offline, or have remote access turned off."
                    },
                modifier = Modifier.fillMaxSize(),
            ) {
                ActionButton(
                    title = "Try again",
                    onClick = {
                        haptics.tabSwitch()
                        onRefresh()
                    },
                )
            }
        UnifiedReachState.Connecting ->
            Box(contentAlignment = Alignment.Center, modifier = Modifier.fillMaxSize()) {
                Row(
                    horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2h),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    WorkingSquares()
                    Text(
                        text = "Reaching your hosts…",
                        style = SikemuxTheme.typography.meta,
                        color = SikemuxTheme.palette.tertiary,
                    )
                }
            }
        UnifiedReachState.Ready ->
            AgentFeedList(
                treeResult = treeResult,
                mixedProjects = mixedProjects,
                recentItems = recentItems,
                emptyText = emptyText,
                hub = hub,
                foldedStore = foldedStore,
                toast = toast,
                nowMs = nowMs,
                refreshing = refreshing,
                onRefresh = onRefresh,
                onOpenChat = onOpenChat,
                onOpenTerminal = onOpenTerminal,
            )
    }
}

@Composable
private fun DefaultUnifiedAsksTab(
    hosts: List<UnifiedHostEntry>,
    selectedProject: SidebarProject?,
    nowMs: Long,
    onOpenAsk: (core: String, callId: String) -> Unit,
) {
    val openAll =
        remember(hosts, selectedProject) {
            hosts.flatMap { host ->
                val paths = selectedProject?.pathsByCore?.get(host.core).orEmpty()
                val ids = selectedProject?.projectIdsByCore?.get(host.core).orEmpty()
                shownCallsOf(host.view)
                    .filter { call -> selectedProject == null || call.project in paths || call.project in ids }
                    .map { call -> host to call }
            }.sortedByDescending { it.second.raisedAt }
        }
    if (openAll.isEmpty()) {
        HomeEmptyState(icon = PhoneIcons.Bell, text = "Nothing waits on you.")
        return
    }
    val bottomClearance = LocalBottomBarClearance.current
    Column(
        modifier =
            Modifier
                .fillMaxSize()
                .verticalScroll(rememberScrollState())
                .padding(
                    start = SikemuxSpace.s4,
                    end = SikemuxSpace.s4,
                    top = SikemuxSpace.s2,
                    bottom = SikemuxSpace.s6 + bottomClearance,
                ),
    ) {
        openAll.forEach { (host, call) ->
            val project =
                host.view?.workspace?.projects?.firstOrNull { it.path == call.project }?.name
                    ?: call.project.substringAfterLast('/')
            ListRow(
                title = CallWords.title(call),
                name = call.asker.name,
                place = project,
                mark = {
                    AgentFaceMark(
                        provider = call.asker.cli,
                        chief = call.asker.chief == true,
                        size = 20.dp,
                        agentId = call.asker.agentId,
                        view = host.view,
                        asking = true,
                    )
                },
                end = {
                    Text(
                        text = formatAgeShort(call.raisedAt, nowMs),
                        style = SikemuxTheme.typography.ui(12f).copy(fontFeatureSettings = "tnum"),
                        color = SikemuxTheme.palette.warn,
                    )
                },
                onClick = { onOpenAsk(host.core, call.id) },
            )
        }
    }
}

private fun collectUnifiedRecent(
    hosts: List<UnifiedHostEntry>,
    selectedProject: SidebarProject?,
): List<RecentFeedItem> {
    val recent = mutableListOf<RecentFeedItem>()
    for (host in hosts) {
        val view = host.view ?: continue
        val allowedIds = selectedProject?.projectIdsByCore?.get(host.core)
        val projectById = view.workspace.projects.associate { it.id to it.name }
        for (chat in view.recent) {
            val matchesScope = selectedProject == null || (allowedIds != null && chat.project in allowedIds)
            if (chat.agentId == null && matchesScope) {
                recent.add(
                    RecentFeedItem(
                        key = "rec:${host.core}:${chat.id}",
                        host = host,
                        chat = chat,
                        projectName = if (selectedProject == null) projectById[chat.project] else null,
                    ),
                )
            }
        }
    }
    recent.sortByDescending { it.chat.activeAt }
    return recent
}
