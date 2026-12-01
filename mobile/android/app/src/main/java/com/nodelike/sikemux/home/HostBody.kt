package com.nodelike.sikemux.home

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.pager.HorizontalPager
import androidx.compose.foundation.pager.PagerState
import androidx.compose.foundation.pager.rememberPagerState
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.DeviceView
import com.nodelike.sikemux.core.HostJoins
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.ProjectInfo
import com.nodelike.sikemux.core.problemOf
import com.nodelike.sikemux.design.ActionButton
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.ButtonKind
import com.nodelike.sikemux.design.LocalAnimationsActive
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxMotion
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics
import com.nodelike.sikemux.terminals.SingleHostTerminalsTab
import kotlinx.coroutines.launch

@Composable
fun HostBody(
    entry: UnifiedHostEntry,
    hub: Hub,
    hostJoins: HostJoins?,
    foldedStore: FoldedGroupsStore,
    toast: AwayToastController,
    searching: Boolean,
    onCloseSearch: () -> Unit,
    callbacks: HomeCallbacks,
    modifier: Modifier = Modifier,
    initialTab: HomeTab = HomeTab.Agents,
    backEnabled: Boolean = true,
    asksTabContent: (@Composable (core: String, scope: ProjectInfo?) -> Unit)? = null,
    artifactsTabContent: (@Composable (core: String, scope: ProjectInfo?) -> Unit)? = null,
) {
    if (entry.status.unpaired) {
        UnpairedHostPrompt(entry = entry, hub = hub, hostJoins = hostJoins, modifier = modifier)
        return
    }
    val view = entry.view
    if (view == null) {
        HostWithoutSnapshot(entry = entry, hub = hub, modifier = modifier)
        return
    }
    HostBodyLoaded(
        entry = entry,
        view = view,
        hub = hub,
        foldedStore = foldedStore,
        toast = toast,
        searching = searching,
        onCloseSearch = onCloseSearch,
        callbacks = callbacks,
        initialTab = initialTab,
        backEnabled = backEnabled,
        asksTabContent = asksTabContent,
        artifactsTabContent = artifactsTabContent,
        modifier = modifier,
    )
}

@Composable
private fun HostBodyLoaded(
    entry: UnifiedHostEntry,
    view: DeviceView,
    hub: Hub,
    foldedStore: FoldedGroupsStore,
    toast: AwayToastController,
    searching: Boolean,
    onCloseSearch: () -> Unit,
    callbacks: HomeCallbacks,
    initialTab: HomeTab,
    backEnabled: Boolean,
    asksTabContent: (@Composable (core: String, scope: ProjectInfo?) -> Unit)?,
    artifactsTabContent: (@Composable (core: String, scope: ProjectInfo?) -> Unit)?,
    modifier: Modifier = Modifier,
) {
    val haptics = LocalHaptics.current
    val scope = rememberCoroutineScope()
    val nowMs = rememberMinuteClockMs()
    val projectScope =
        remember(view, entry.device.project) {
            view.workspace.projects.firstOrNull { it.id == entry.device.project }
        }
    var providerFilter by remember(entry.core) { mutableStateOf("all") }
    var pickingProject by remember(entry.core) { mutableStateOf(false) }
    var refreshing by remember(entry.core) { mutableStateOf(false) }

    val providers = remember(view, projectScope?.id) { collectScopeProviders(view, projectScope) }
    val activeProvider = if (providerFilter in providers) providerFilter else "all"
    val reduced = SikemuxTheme.reducedMotion
    val pagerState = rememberPagerState(initialPage = initialTab.ordinal, pageCount = { HomeTab.entries.size })
    var programmaticPage by remember(entry.core) { mutableStateOf<Int?>(null) }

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

    LaunchedEffect(initialTab) {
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

    if (searching) {
        ChatSearch(
            core = entry.core,
            view = view,
            scopeProject = projectScope,
            fullAccess = entry.full,
            hostName = entry.name,
            hub = hub,
            nowMs = nowMs,
            onOpenChat = { c, a, find ->
                onCloseSearch()
                callbacks.onOpenChat(c, a, find)
            },
            onClose = onCloseSearch,
            backEnabled = backEnabled,
            modifier = modifier,
        )
        return
    }

    BackHandler(enabled = backEnabled && !pickingProject && pagerState.currentPage != HomeTab.Agents.ordinal) {
        haptics.tabSwitch()
        selectTab(HomeTab.Agents)
    }

    val openAsksCount = remember(view, projectScope) { projectScope?.calls?.toInt() ?: openCallsOf(view).size }
    val factsLine = remember(entry, view) { resolveFactsLine(entry, view) }
    val pickable = view.workspace.projects.isNotEmpty() || providers.size > 1
    val treeResult =
        remember(entry, projectScope?.id, activeProvider) {
            buildSingleHostTeams(entry, projectScope, activeProvider)
        }
    val recentItems =
        remember(entry, view.recent, projectScope?.id, activeProvider) {
            collectSingleRecent(entry, view, projectScope, activeProvider)
        }

    fun triggerRefresh() {
        refreshing = true
        hub.retry(entry.core)
        scope.launch {
            hub.reloadDevices()
            refreshing = false
        }
    }

    Column(modifier = modifier.fillMaxSize()) {
        ProjectHeader(
            title = projectScope?.name ?: "All projects",
            subtitle = factsLine,
            provider = activeProvider.takeIf { it != "all" },
            pickable = pickable,
            onPick = {
                haptics.tabSwitch()
                pickingProject = true
            },
        )
        HostTabs(
            selectedTab = HomeTab.entries[pagerState.currentPage],
            openAsksCount = openAsksCount,
            indicatorPosition = pagerState.currentPage + pagerState.currentPageOffsetFraction,
            onSelect = ::selectTab,
            modifier = Modifier.padding(horizontal = SikemuxSpace.s4, vertical = SikemuxSpace.s1),
        )
        HostBodyPager(
            pagerState = pagerState,
            entry = entry,
            view = view,
            projectScope = projectScope,
            treeResult = treeResult,
            recentItems = recentItems,
            hub = hub,
            foldedStore = foldedStore,
            toast = toast,
            nowMs = nowMs,
            refreshing = refreshing,
            onRefresh = ::triggerRefresh,
            callbacks = callbacks,
            asksTabContent = asksTabContent,
            artifactsTabContent = artifactsTabContent,
            modifier = Modifier.weight(1f).fillMaxWidth(),
        )
    }

    if (pickingProject) {
        ProjectSheet(
            hostName = entry.name,
            view = view,
            chosenProjectId = projectScope?.id,
            allDescription = summarizeHostView(view),
            offeredProviders = providers,
            chosenProvider = activeProvider,
            onChooseProvider = { providerFilter = it },
            onChooseProject = { nextProjectId ->
                pickingProject = false
                hub.updateOptimistic(entry.core) { it.copy(project = nextProjectId) }
            },
            onDismiss = { pickingProject = false },
        )
    }
}

@Composable
private fun HostBodyPager(
    pagerState: PagerState,
    entry: UnifiedHostEntry,
    view: DeviceView,
    projectScope: ProjectInfo?,
    treeResult: UnifiedTreeResult,
    recentItems: List<RecentFeedItem>,
    hub: Hub,
    foldedStore: FoldedGroupsStore,
    toast: AwayToastController,
    nowMs: Long,
    refreshing: Boolean,
    onRefresh: () -> Unit,
    callbacks: HomeCallbacks,
    asksTabContent: (@Composable (core: String, scope: ProjectInfo?) -> Unit)?,
    artifactsTabContent: (@Composable (core: String, scope: ProjectInfo?) -> Unit)?,
    modifier: Modifier = Modifier,
) {
    val scope = rememberCoroutineScope()
    val parentActive = LocalAnimationsActive.current
    val emptyAgents = if (projectScope != null) "No agents in ${projectScope.name}." else "No agents running."
    HorizontalPager(
        state = pagerState,
        beyondViewportPageCount = HomeTab.entries.size - 1,
        modifier = modifier,
    ) { page ->
        val pageActive = parentActive && (pagerState.currentPage == page || pagerState.isScrollInProgress)
        CompositionLocalProvider(LocalAnimationsActive provides pageActive) {
            when (HomeTab.entries[page]) {
                HomeTab.Agents ->
                    AgentFeedList(
                        treeResult = treeResult,
                        hostCount = 1,
                        mixedProjects = projectScope == null,
                        recentItems = recentItems,
                        emptyText = emptyAgents,
                        hub = hub,
                        foldedStore = foldedStore,
                        toast = toast,
                        nowMs = nowMs,
                        refreshing = refreshing,
                        onRefresh = onRefresh,
                        onOpenChat = { c, a -> callbacks.onOpenChat(c, a, null) },
                        onOpenTerminals = { scope.launch { pagerState.scrollToPage(HomeTab.Terminals.ordinal) } },
                    )
                HomeTab.Terminals ->
                    SingleHostTerminalsTab(
                        core = entry.core,
                        hostName = entry.name,
                        view = view,
                        scope = projectScope,
                        refreshing = refreshing,
                        onRefresh = onRefresh,
                        stale = entry.stale,
                    )
                HomeTab.Asks ->
                    if (asksTabContent != null) {
                        asksTabContent(entry.core, projectScope)
                    } else {
                        DefaultSingleHostAsksTab(entry, view, projectScope, nowMs, callbacks.onOpenAsk)
                    }
                HomeTab.Artifacts ->
                    if (artifactsTabContent != null) {
                        artifactsTabContent(entry.core, projectScope)
                    } else {
                        HomeEmptyState(icon = PhoneIcons.Presentation, text = "No artifacts yet.")
                    }
            }
        }
    }
}

@Composable
private fun UnpairedHostPrompt(
    entry: UnifiedHostEntry,
    hub: Hub,
    hostJoins: HostJoins?,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val haptics = LocalHaptics.current
    val scope = rememberCoroutineScope()
    var forgetting by remember(entry.core) { mutableStateOf(false) }
    var problem by remember(entry.core) { mutableStateOf<String?>(null) }

    HomePromptState(
        icon = PhoneIcons.Unlink,
        title = "This host no longer knows this phone",
        modifier = modifier.fillMaxSize(),
    ) {
        if (problem != null) {
            Text(text = problem.orEmpty(), style = SikemuxTheme.typography.meta, color = palette.danger)
        }
        ActionButton(
            title = if (forgetting) "Forgetting…" else "Forget this host",
            kind = ButtonKind.Danger,
            busy = forgetting,
            leadingIcon = { BrandMark(vector = PhoneIcons.Trash, size = 17.dp, tint = palette.danger) },
            onClick = {
                if (forgetting) return@ActionButton
                haptics.askDeny()
                forgetting = true
                problem = null
                scope.launch {
                    try {
                        hub.forget(entry.core)
                        hostJoins?.forgotHost(entry.core)
                    } catch (error: Throwable) {
                        haptics.errorReject()
                        problem = problemOf(error)
                        forgetting = false
                    }
                }
            },
        )
    }
}

private fun collectScopeProviders(
    view: DeviceView,
    scope: ProjectInfo?,
): List<String> {
    val set = LinkedHashSet<String>()
    view.chats.filter { scope == null || projectOf(view, it.agentId) == scope.id }.forEach { set.add(it.provider) }
    view.recent.filter { scope == null || it.project == scope.id }.forEach { set.add(it.provider) }
    return set.toList()
}

private fun collectSingleRecent(
    entry: UnifiedHostEntry,
    view: DeviceView,
    scope: ProjectInfo?,
    provider: String,
): List<RecentFeedItem> =
    view.recent
        .filter { it.agentId == null && listedInScope(scope, provider, it.project, it.provider) }
        .map { chat -> RecentFeedItem("rec:${entry.core}:${chat.id}", entry, chat, null) }

private fun resolveFactsLine(
    entry: UnifiedHostEntry,
    view: DeviceView,
): String =
    if (entry.showOnline && !entry.status.online) {
        listOfNotNull(entry.device.channelLabel, summarizeHostView(view)).joinToString(" · ")
    } else {
        entry.status.facts
    }
