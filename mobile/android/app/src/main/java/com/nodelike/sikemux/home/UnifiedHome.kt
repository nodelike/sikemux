package com.nodelike.sikemux.home

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.pager.HorizontalPager
import androidx.compose.foundation.pager.rememberPagerState
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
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
import com.nodelike.sikemux.design.LocalAnimationsActive
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxMotion
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.WorkingSquares
import com.nodelike.sikemux.haptics.LocalHaptics
import com.nodelike.sikemux.terminals.TerminalHostInput
import com.nodelike.sikemux.terminals.UnifiedTerminalsTab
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
    initialTab: HomeTab = HomeTab.Agents,
    backEnabled: Boolean = true,
    asksTabContent: (@Composable (hosts: List<UnifiedHostEntry>) -> Unit)? = null,
    artifactsTabContent: (@Composable (hosts: List<UnifiedHostEntry>) -> Unit)? = null,
) {
    val haptics = LocalHaptics.current
    val scope = rememberCoroutineScope()
    val nowMs = rememberMinuteClockMs()
    val reduced = SikemuxTheme.reducedMotion
    val pagerState = rememberPagerState(initialPage = initialTab.ordinal, pageCount = { HomeTab.entries.size })
    var programmaticPage by remember { mutableStateOf<Int?>(null) }

    fun selectTab(tab: HomeTab) {
        programmaticPage = tab.ordinal
        scope.launch {
            if (reduced) {
                pagerState.scrollToPage(tab.ordinal)
            } else {
                pagerState.animateScrollToPage(tab.ordinal, animationSpec = SikemuxMotion.snappy(false))
            }
        }
    }

    androidx.compose.runtime.LaunchedEffect(initialTab) {
        if (pagerState.currentPage != initialTab.ordinal) {
            programmaticPage = initialTab.ordinal
            pagerState.scrollToPage(initialTab.ordinal)
        }
    }
    PagerTabSwipeHaptics(pagerState) { settled ->
        val expected = programmaticPage
        if (expected == settled) {
            programmaticPage = null
            true
        } else {
            programmaticPage = null
            false
        }
    }
    BackHandler(enabled = backEnabled && pagerState.currentPage != HomeTab.Agents.ordinal) {
        haptics.tabSwitch()
        selectTab(HomeTab.Agents)
    }
    var refreshing by remember { mutableStateOf(false) }

    val totalOpenAsks = remember(hosts) { hosts.sumOf { openCallsOf(it.view).size } }
    val treeResult = remember(hosts) { buildUnifiedTeams(hosts) }
    val recentItems = remember(hosts) { collectUnifiedRecent(hosts) }
    val reachState = remember(hosts, unpaired, joinStates) { resolveUnifiedReachState(hosts, unpaired, joinStates) }

    val terminalInputs =
        remember(hosts) {
            hosts.map { TerminalHostInput(core = it.core, name = it.name, view = it.view, stale = it.stale) }
        }

    fun triggerRefresh() {
        refreshing = true
        retryAllHosts(hosts, unpaired, joinStates, hub, hostJoins)
        callbacks.onRetryAccountHosts()
        scope.launch {
            hub.reloadDevices()
            refreshing = false
        }
    }

    Column(modifier = modifier.fillMaxSize()) {
        HostTabs(
            selectedTab = HomeTab.entries[pagerState.currentPage],
            openAsksCount = totalOpenAsks,
            indicatorPosition = pagerState.currentPage + pagerState.currentPageOffsetFraction,
            onSelect = ::selectTab,
            modifier = Modifier.padding(horizontal = SikemuxSpace.s4, vertical = SikemuxSpace.s1),
        )

        val parentActive = LocalAnimationsActive.current
        HorizontalPager(
            state = pagerState,
            beyondViewportPageCount = HomeTab.entries.size - 1,
            modifier = Modifier.weight(1f).fillMaxWidth(),
        ) { page ->
            val pageActive = parentActive && (pagerState.currentPage == page || pagerState.isScrollInProgress)
            CompositionLocalProvider(LocalAnimationsActive provides pageActive) {
                when (HomeTab.entries[page]) {
                    HomeTab.Agents ->
                        UnifiedAgentsPage(
                            reachState = reachState,
                            treeResult = treeResult,
                            hostCount = hosts.size,
                            recentItems = recentItems,
                            hub = hub,
                            foldedStore = foldedStore,
                            toast = toast,
                            nowMs = nowMs,
                            refreshing = refreshing,
                            onRefresh = ::triggerRefresh,
                            onOpenChat = { c, a -> callbacks.onOpenChat(c, a, null) },
                            onOpenTerminals = {
                                scope.launch { pagerState.scrollToPage(HomeTab.Terminals.ordinal) }
                            },
                        )
                    HomeTab.Terminals -> {
                        UnifiedTerminalsTab(
                            hosts = terminalInputs,
                            refreshing = refreshing,
                            onRefresh = ::triggerRefresh,
                        )
                    }
                    HomeTab.Asks -> {
                        if (asksTabContent != null) {
                            asksTabContent(hosts)
                        } else {
                            DefaultUnifiedAsksTab(
                                hosts = hosts,
                                nowMs = nowMs,
                                onOpenAsk = callbacks.onOpenAsk,
                            )
                        }
                    }
                    HomeTab.Artifacts -> {
                        if (artifactsTabContent != null) {
                            artifactsTabContent(hosts)
                        } else {
                            HomeEmptyState(icon = PhoneIcons.Presentation, text = "No artifacts yet.")
                        }
                    }
                }
            }
        }
    }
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
    hostCount: Int,
    recentItems: List<RecentFeedItem>,
    hub: Hub,
    foldedStore: FoldedGroupsStore,
    toast: AwayToastController,
    nowMs: Long,
    refreshing: Boolean,
    onRefresh: () -> Unit,
    onOpenChat: (core: String, agentId: String) -> Unit,
    onOpenTerminals: () -> Unit,
) {
    val haptics = LocalHaptics.current
    when (reachState) {
        UnifiedReachState.AllOffline ->
            HomePromptState(
                icon = PhoneIcons.Laptop,
                title = "Can't reach your hosts",
                body = "They may be asleep, offline, or have remote access turned off.",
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
                hostCount = hostCount,
                mixedProjects = true,
                recentItems = recentItems,
                emptyText = "No agents running.",
                hub = hub,
                foldedStore = foldedStore,
                toast = toast,
                nowMs = nowMs,
                refreshing = refreshing,
                onRefresh = onRefresh,
                onOpenChat = onOpenChat,
                onOpenTerminals = onOpenTerminals,
            )
    }
}

@Composable
private fun DefaultUnifiedAsksTab(
    hosts: List<UnifiedHostEntry>,
    nowMs: Long,
    onOpenAsk: (core: String, callId: String) -> Unit,
) {
    val openAll =
        remember(hosts) {
            hosts.flatMap { host ->
                openCallsOf(host.view).map { call -> host to call }
            }.sortedByDescending { it.second.raisedAt }
        }
    if (openAll.isEmpty()) {
        HomeEmptyState(icon = PhoneIcons.Message, text = "Nothing waits on you.")
        return
    }
    Column(
        modifier = Modifier.fillMaxSize().padding(horizontal = SikemuxSpace.s4, vertical = SikemuxSpace.s2),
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

private fun collectUnifiedRecent(hosts: List<UnifiedHostEntry>): List<RecentFeedItem> {
    val recent = mutableListOf<RecentFeedItem>()
    for (host in hosts) {
        val view = host.view ?: continue
        val projectById = view.workspace.projects.associate { it.id to it.name }
        for (chat in view.recent) {
            if (chat.agentId != null) continue
            recent.add(
                RecentFeedItem(
                    key = "rec:${host.core}:${chat.id}",
                    host = host,
                    chat = chat,
                    projectName = projectById[chat.project],
                ),
            )
        }
    }
    recent.sortByDescending { it.chat.activeAt }
    return recent
}
