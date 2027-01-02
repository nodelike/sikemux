package com.nodelike.sikemux.home

import androidx.compose.animation.Crossfade
import androidx.compose.animation.core.snap
import androidx.compose.animation.core.tween
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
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
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxMotion
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.rememberMinuteClockMs
import com.nodelike.sikemux.haptics.LocalHaptics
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
    activeTab: HomeTab = HomeTab.Agents,
    backEnabled: Boolean = true,
    asksTabContent: (@Composable (core: String, scope: ProjectInfo?) -> Unit)? = null,
    artifactsTabContent: (@Composable (core: String, scope: ProjectInfo?) -> Unit)? = null,
) {
    if (entry.status.unpaired) {
        UnpairedHostPrompt(
            entry = entry,
            hub = hub,
            hostJoins = hostJoins,
            modifier = modifier.navigationBarsPadding(),
        )
        return
    }
    val view = entry.view
    if (view == null) {
        HostWithoutSnapshot(entry = entry, hub = hub, modifier = modifier.navigationBarsPadding())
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
        activeTab = activeTab,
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
    activeTab: HomeTab,
    backEnabled: Boolean,
    asksTabContent: (@Composable (core: String, scope: ProjectInfo?) -> Unit)?,
    artifactsTabContent: (@Composable (core: String, scope: ProjectInfo?) -> Unit)?,
    modifier: Modifier = Modifier,
) {
    val scope = rememberCoroutineScope()
    val nowMs = rememberMinuteClockMs()
    val reduced = SikemuxTheme.reducedMotion
    val projectScope =
        remember(view, entry.device.project) {
            view.workspace.projects.firstOrNull { it.id == entry.device.project }
        }
    var refreshing by remember(entry.core) { mutableStateOf(false) }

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

    val treeResult =
        remember(entry, projectScope?.id) {
            buildSingleHostTeams(entry, projectScope, "all")
        }
    val recentItems =
        remember(entry, view.recent, projectScope?.id) {
            collectSingleRecent(entry, view, projectScope)
        }
    val emptyAgents = if (projectScope != null) "No agents in ${projectScope.name}." else "No agents running."

    fun triggerRefresh() {
        refreshing = true
        hub.retry(entry.core)
        callbacks.onRetryAccountHosts()
        scope.launch {
            hub.reloadDevices()
            refreshing = false
        }
    }

    Crossfade(
        targetState = activeTab,
        animationSpec = if (reduced) snap() else tween(SikemuxMotion.DUR_1_MS),
        label = "hostTab",
        modifier = modifier.fillMaxSize(),
    ) { tab ->
        when (tab) {
            HomeTab.Agents ->
                AgentFeedList(
                    treeResult = treeResult,
                    mixedProjects = projectScope == null,
                    recentItems = recentItems,
                    emptyText = emptyAgents,
                    hub = hub,
                    foldedStore = foldedStore,
                    toast = toast,
                    nowMs = nowMs,
                    refreshing = refreshing,
                    onRefresh = ::triggerRefresh,
                    onOpenChat = { c, a -> callbacks.onOpenChat(c, a, null) },
                    onOpenTerminal = callbacks.onOpenTerminal,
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
                        hostJoins?.forgotHost(entry.core, entry.device.owningServerId)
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

private fun collectSingleRecent(
    entry: UnifiedHostEntry,
    view: DeviceView,
    scope: ProjectInfo?,
): List<RecentFeedItem> =
    view.recent
        .filter { it.agentId == null && listedInScope(scope, "all", it.project, it.provider) }
        .map { chat -> RecentFeedItem("rec:${entry.core}:${chat.id}", entry, chat, null) }
