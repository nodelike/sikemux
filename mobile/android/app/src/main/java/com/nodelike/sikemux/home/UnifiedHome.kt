package com.nodelike.sikemux.home

import androidx.compose.foundation.layout.Column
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
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.HostJoins
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.formatAgeShort
import com.nodelike.sikemux.design.ListRow
import com.nodelike.sikemux.design.LocalAnimationsActive
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxMotion
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.terminals.TerminalHostInput
import com.nodelike.sikemux.terminals.UnifiedTerminalsTab
import kotlinx.coroutines.launch

@Composable
fun UnifiedHome(
    hosts: List<UnifiedHostEntry>,
    unpaired: List<AccountHostInfo>,
    hub: Hub,
    hostJoins: HostJoins?,
    foldedStore: FoldedGroupsStore,
    toast: AwayToastController,
    callbacks: HomeCallbacks,
    modifier: Modifier = Modifier,
    initialTab: HomeTab = HomeTab.Agents,
    asksTabContent: (@Composable (hosts: List<UnifiedHostEntry>) -> Unit)? = null,
    artifactsTabContent: (@Composable (hosts: List<UnifiedHostEntry>) -> Unit)? = null,
) {
    val scope = rememberCoroutineScope()
    val nowMs = rememberMinuteClockMs()
    val reduced = SikemuxTheme.reducedMotion
    val pagerState = rememberPagerState(initialPage = initialTab.ordinal, pageCount = { HomeTab.entries.size })
    var programmaticPage by remember { mutableStateOf<Int?>(null) }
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
    var refreshing by remember { mutableStateOf(false) }

    val showHostTags = hosts.size > 1
    val totalOpenAsks = remember(hosts) { hosts.sumOf { openCallsOf(it.view).size } }
    val treeResult = remember(hosts) { buildUnifiedTeams(hosts) }

    val recentAndUncached = remember(hosts) { collectUnifiedRecentAndUncached(hosts) }

    val terminalInputs =
        remember(hosts) {
            hosts.map { TerminalHostInput(core = it.core, name = it.name, view = it.view, stale = it.stale) }
        }

    fun triggerRefresh() {
        refreshing = true
        hosts.forEach { hub.retry(it.core) }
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
            onSelect = { tab ->
                programmaticPage = tab.ordinal
                scope.launch {
                    if (reduced) {
                        pagerState.scrollToPage(tab.ordinal)
                    } else {
                        pagerState.animateScrollToPage(tab.ordinal, animationSpec = SikemuxMotion.snappy(false))
                    }
                }
            },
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
                    HomeTab.Agents -> {
                        AgentFeedList(
                            treeResult = treeResult,
                            hostCount = hosts.size,
                            mixedProjects = true,
                            unpaired = unpaired,
                            recentItems = recentAndUncached.first,
                            uncachedHosts = recentAndUncached.second,
                            emptyText = "No agents running.",
                            hub = hub,
                            hostJoins = hostJoins,
                            foldedStore = foldedStore,
                            toast = toast,
                            nowMs = nowMs,
                            refreshing = refreshing,
                            onRefresh = ::triggerRefresh,
                            onOpenChat = { c, a -> callbacks.onOpenChat(c, a, null) },
                            onOpenTerminals = { scope.launch { pagerState.scrollToPage(HomeTab.Terminals.ordinal) } },
                        )
                    }
                    HomeTab.Terminals -> {
                        UnifiedTerminalsTab(
                            hosts = terminalInputs,
                            showHostTags = showHostTags,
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
                                showHostTags = showHostTags,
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

@Composable
private fun DefaultUnifiedAsksTab(
    hosts: List<UnifiedHostEntry>,
    showHostTags: Boolean,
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
                title = call.headline ?: call.question,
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
                    if (showHostTags) HostTag(name = host.name)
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

private fun collectUnifiedRecentAndUncached(
    hosts: List<UnifiedHostEntry>,
): Pair<List<RecentFeedItem>, List<UnifiedHostEntry>> {
    val recent = mutableListOf<RecentFeedItem>()
    val uncached = mutableListOf<UnifiedHostEntry>()
    for (host in hosts) {
        val view = host.view
        if (view == null) {
            uncached.add(host)
            continue
        }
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
    return recent to uncached
}
