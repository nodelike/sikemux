package com.nodelike.sikemux.home

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.auth.ServerSummary
import com.nodelike.sikemux.core.ActiveHostSelection
import com.nodelike.sikemux.core.HostJoinState
import com.nodelike.sikemux.core.HostJoins
import com.nodelike.sikemux.core.HostSnapshot
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.LastNewChatHostStore
import com.nodelike.sikemux.core.LimitsStore
import com.nodelike.sikemux.core.NewChatHostCandidate
import com.nodelike.sikemux.core.PairedBackdrop
import com.nodelike.sikemux.core.PairedDevice
import com.nodelike.sikemux.core.resolveDefaultNewChatCore
import com.nodelike.sikemux.core.summarizeHostStatus
import com.nodelike.sikemux.design.LocalBottomBarClearance
import com.nodelike.sikemux.design.PaneBackdrop
import com.nodelike.sikemux.design.SikemuxPalette
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.updates.UpdatePill
import com.nodelike.sikemux.updates.UpdateState

@Immutable
internal data class ResolvedSidebarState(
    val data: HomeSidebarData,
    val selectedProject: SidebarProject?,
    val pendingAsksCount: Int,
)

@Composable
internal fun rememberHomeSidebarData(
    hostEntries: List<UnifiedHostEntry>,
    activeEntry: UnifiedHostEntry?,
    servers: List<ServerSummary>,
    unpaired: List<AccountHostInfo>,
    joinStates: Map<String, HostJoinState>,
    selectedCore: String?,
    singleHost: Boolean,
    unifiedProjectKey: String?,
    artifactRefs: List<SidebarArtifactRef>,
    snoozeTick: Int = 0,
): ResolvedSidebarState {
    val projects =
        remember(hostEntries, activeEntry, artifactRefs, snoozeTick) {
            buildSidebarProjects(hostEntries, activeEntry, artifactRefs)
        }
    val orgs = remember(projects, hostEntries, servers) { buildSidebarOrgs(projects, hostEntries, servers) }
    val selectedProjectKey =
        if (activeEntry != null) {
            activeEntry.device.project?.takeIf { id -> projects.any { it.key == id } }
        } else {
            unifiedProjectKey?.takeIf { key -> projects.any { it.key == key } }
        }
    val selectedProject =
        remember(projects, selectedProjectKey) {
            selectedProjectKey?.let { key -> projects.firstOrNull { it.key == key } }
        }
    val allAgentsCount = remember(hostEntries, activeEntry) { countActiveAgents(hostEntries, activeEntry, null) }
    val allAsksCount =
        remember(hostEntries, activeEntry, snoozeTick) {
            countPendingAsks(hostEntries, activeEntry, null)
        }
    val pendingAsksCount =
        remember(hostEntries, activeEntry, selectedProject, snoozeTick) {
            countPendingAsks(hostEntries, activeEntry, selectedProject)
        }
    val allArtifactsCount =
        remember(hostEntries, activeEntry, artifactRefs) {
            countSidebarArtifacts(hostEntries, activeEntry, artifactRefs)
        }
    val hosts =
        remember(hostEntries, unpaired, joinStates, selectedCore) {
            buildSidebarHosts(hostEntries, unpaired, joinStates, selectedCore)
        }
    val searchAgents = remember(hostEntries, activeEntry) { buildSidebarSearchAgents(hostEntries, activeEntry) }
    val searchRecents = remember(hostEntries, activeEntry) { buildSidebarSearchRecents(hostEntries, activeEntry) }
    val data =
        remember(
            allAgentsCount,
            allAsksCount,
            allArtifactsCount,
            projects,
            orgs,
            selectedProjectKey,
            hosts,
            singleHost,
            searchAgents,
            searchRecents,
        ) {
            HomeSidebarData(
                allAgentsCount = allAgentsCount,
                allAsksCount = allAsksCount,
                allArtifactsCount = allArtifactsCount,
                totalAsksCount = allAsksCount,
                projects = projects,
                orgs = orgs,
                selectedProjectKey = selectedProjectKey,
                hosts = hosts,
                singleHost = singleHost,
                searchAgents = searchAgents,
                searchRecents = searchRecents,
            )
        }
    return ResolvedSidebarState(
        data = data,
        selectedProject = selectedProject,
        pendingAsksCount = pendingAsksCount,
    )
}

@Composable
internal fun HomeMainSurface(
    hostEntries: List<UnifiedHostEntry>,
    unpaired: List<AccountHostInfo>,
    joinStates: Map<String, HostJoinState>,
    singleHost: Boolean,
    selectedCore: String?,
    selectedUnpaired: AccountHostInfo?,
    keptCores: List<String>,
    activeEntry: UnifiedHostEntry?,
    activeTab: HomeTab,
    selectedProject: SidebarProject?,
    pendingAsksCount: Int,
    isSearching: Boolean,
    searchingCore: String?,
    cornerClearance: Dp,
    hub: Hub,
    hostJoins: HostJoins?,
    limitsStore: LimitsStore?,
    foldedStore: FoldedGroupsStore,
    toast: AwayToastController,
    updateState: UpdateState,
    dismissedUpdateVersionCode: Int,
    backEnabled: Boolean,
    callbacks: HomeCallbacks,
    onOpenSidebar: () -> Unit,
    onSelectHost: (String?) -> Unit,
    onSelectProject: (String?) -> Unit,
    onSelectTab: (HomeTab) -> Unit,
    onStartSearch: () -> Unit,
    onCloseSearch: () -> Unit,
    onOpenHosts: () -> Unit,
    onManageHost: (PairedDevice) -> Unit,
    onOpenLimits: () -> Unit,
    onNewChat: (() -> Unit)?,
    asksTabContent: (
        @Composable (hosts: List<UnifiedHostEntry>, singleCore: String?, scope: SidebarProject?) -> Unit
    )?,
    artifactsTabContent: (
        @Composable (hosts: List<UnifiedHostEntry>, singleCore: String?, scope: SidebarProject?) -> Unit
    )?,
) {
    val activeBackdrop = activeEntry?.device?.backdrop
    val activeBackdropLook = remember(activeBackdrop?.look) { resolveBackdropLook(activeBackdrop?.look) }
    val showCorner = shouldShowHomeCorner(activeTab, isSearching, selectedUnpaired, pendingAsksCount, onNewChat != null)
    val idleClearance = if (activeTab == HomeTab.Asks) 0.dp else SikemuxSpace.s4
    val clearance = if (showCorner) cornerClearance else idleClearance
    val showHomeChrome = shouldShowHomeChrome(activeTab, isSearching, selectedUnpaired)

    Box(modifier = Modifier.fillMaxSize().background(SikemuxTheme.palette.ground)) {
        if (shouldRenderBackdrop(activeEntry, activeBackdrop)) {
            PaneBackdrop(imagePath = activeBackdrop?.image?.uri, look = activeBackdropLook)
        }

        Column(modifier = Modifier.fillMaxSize().statusBarsPadding()) {
            if (showHomeChrome) {
                HomeTopBar(
                    activeTab = activeTab,
                    singleHost = singleHost,
                    activeEntry = activeEntry,
                    searching = isSearching,
                    onOpenSidebar = onOpenSidebar,
                    onSearch = onStartSearch,
                    limitsStore = limitsStore,
                    onOpenLimits = onOpenLimits,
                )

                if (!singleHost) {
                    HostSwitcher(
                        hosts = hostEntries,
                        unpaired = unpaired,
                        joinStates = joinStates,
                        selectedCore = selectedCore,
                        onSelect = onSelectHost,
                        onOpenHosts = onOpenHosts,
                        onManageHost = onManageHost,
                    )
                }

                if (selectedProject != null && selectedUnpaired == null && !isSearching) {
                    ActiveProjectScopeBar(
                        project = selectedProject,
                        onOpenSidebar = onOpenSidebar,
                        onClear = { onSelectProject(null) },
                    )
                }

                UpdatePill(
                    state = updateState,
                    onAction = callbacks.onUpdateAction,
                    dismissedVersionCode = dismissedUpdateVersionCode,
                    onDismiss = callbacks.onUpdateDismiss,
                    modifier =
                        Modifier.fillMaxWidth().padding(horizontal = SikemuxSpace.s4, vertical = SikemuxSpace.s1),
                )
            }

            CompositionLocalProvider(LocalBottomBarClearance provides clearance) {
                Box(modifier = Modifier.weight(1f).fillMaxWidth()) {
                    HomePanesContainer(
                        hostEntries = hostEntries,
                        selectedCore = selectedCore,
                        selectedUnpaired = selectedUnpaired,
                        keptCores = keptCores,
                        unpaired = unpaired,
                        joinStates = joinStates,
                        searchingCore = searchingCore,
                        hub = hub,
                        hostJoins = hostJoins,
                        foldedStore = foldedStore,
                        toast = toast,
                        activeTab = activeTab,
                        selectedUnifiedProject = if (activeEntry == null) selectedProject else null,
                        backEnabled = backEnabled,
                        callbacks = callbacks,
                        onCloseSearch = onCloseSearch,
                        asksTabContent = asksTabContent,
                        artifactsTabContent = artifactsTabContent,
                        modifier = Modifier.fillMaxSize(),
                    )

                    if (showCorner) {
                        HomeCornerOverlay(
                            pendingAsks = pendingAsksCount,
                            onAsksTab = activeTab == HomeTab.Asks,
                            onToggleAsks = {
                                onSelectTab(if (activeTab == HomeTab.Asks) HomeTab.Agents else HomeTab.Asks)
                            },
                            onNewChat = onNewChat,
                            modifier = Modifier.fillMaxSize(),
                        )
                    }
                }
            }
        }
    }
}

internal fun resolveNewChatAction(
    activeEntry: UnifiedHostEntry?,
    selectedUnpaired: AccountHostInfo?,
    fullAccessHosts: List<UnifiedHostEntry>,
    selectedProject: SidebarProject?,
    lastHostStore: LastNewChatHostStore,
    onOpenNewChat: (core: String, projectId: String?) -> Unit,
): (() -> Unit)? {
    if (selectedUnpaired != null) return null
    if (activeEntry != null) {
        if (!activeEntry.full || activeEntry.status.unpaired || activeEntry.view == null) return null
        val projectId = activeEntry.device.project
        return { onOpenNewChat(activeEntry.core, projectId) }
    }
    if (fullAccessHosts.isEmpty()) return null
    return {
        val targetCore =
            resolveDefaultNewChatCore(
                selectedCore = null,
                lastUsedCore = lastHostStore.get(),
                hosts =
                    fullAccessHosts.map {
                        NewChatHostCandidate(
                            core = it.core,
                            fullAccess = true,
                            online = it.showOnline,
                        )
                    },
            )
        if (targetCore != null) {
            val targetProjectId = selectedProject?.projectIdsByCore?.get(targetCore)?.firstOrNull()
            onOpenNewChat(targetCore, targetProjectId)
        }
    }
}

@Composable
internal fun PromotePairedSelection(
    selectedUnpairedKey: String?,
    hostEntries: List<UnifiedHostEntry>,
    hub: Hub,
    onClear: () -> Unit,
) {
    LaunchedEffect(selectedUnpairedKey, hostEntries) {
        val pending = selectedUnpairedKey ?: return@LaunchedEffect
        if (hostEntries.any { it.core == pending }) {
            onClear()
            hub.selectHost(ActiveHostSelection.Single(pending))
        }
    }
}

@Composable
internal fun rememberKeptCores(
    selectedCore: String?,
    isPaired: Boolean,
    hostEntries: List<UnifiedHostEntry>,
): List<String> {
    val visited = remember { mutableStateListOf<String>() }
    if (selectedCore != null && isPaired && selectedCore !in visited) visited.add(selectedCore)
    return visited.filter { c -> hostEntries.any { it.core == c } }
}

@Composable
internal fun rememberActiveHostPalette(activeEntry: UnifiedHostEntry?): SikemuxPalette =
    remember(activeEntry?.device?.palette, activeEntry?.view?.workspace?.palette) {
        SikemuxPalette.fromPublished(activeEntry?.view?.workspace?.palette ?: activeEntry?.device?.palette)
    }

internal fun applyHostSelection(
    nextCore: String?,
    unpaired: List<AccountHostInfo>,
    hub: Hub,
): String? =
    when {
        nextCore == null -> {
            hub.selectHost(ActiveHostSelection.All)
            null
        }
        unpaired.any { it.key == nextCore } -> nextCore
        else -> {
            hub.selectHost(ActiveHostSelection.Single(nextCore))
            null
        }
    }

internal fun buildHostEntries(
    devices: List<PairedDevice>,
    snapshots: Map<String, HostSnapshot>,
    accountHosts: List<AccountHostInfo>,
    phoneOffline: Boolean = false,
): List<UnifiedHostEntry> {
    val accountByKey = accountHosts.associateBy { it.key }
    return devices.map { device ->
        val snapshot = snapshots[device.core] ?: HostSnapshot(core = device.core)
        val status = summarizeHostStatus(snapshot, device, phoneOffline = phoneOffline)
        val showOnline = status.online || (status.stale && snapshot.quietReconnect)
        val connecting = !showOnline && status.connecting && status.problem == null
        val accountHost = accountByKey[device.core]
        val name = accountHost?.name?.takeIf { it.isNotBlank() } ?: device.displayName
        val hostKind =
            resolveHostKind(
                viewKind = snapshot.view?.hostKind,
                infoKind = snapshot.hostInfo?.kind,
                savedKind = device.hostKind,
            )
        UnifiedHostEntry(device.core, name, device, snapshot, status, showOnline, connecting, hostKind)
    }
}

internal fun resolveSelectedCore(
    hostEntries: List<UnifiedHostEntry>,
    unpaired: List<AccountHostInfo>,
    selection: ActiveHostSelection,
    selectedUnpairedKey: String?,
): String? =
    when {
        hostEntries.size == 1 && unpaired.isEmpty() -> hostEntries.first().core
        selectedUnpairedKey != null && unpaired.any { it.key == selectedUnpairedKey } -> selectedUnpairedKey
        selection is ActiveHostSelection.Single ->
            selection.core.takeIf { core -> hostEntries.any { it.core == core } }
        else -> null
    }

internal fun shouldRenderBackdrop(
    activeEntry: UnifiedHostEntry?,
    backdrop: PairedBackdrop?,
): Boolean {
    if (activeEntry == null) return false
    return backdrop == null || backdrop.texture || backdrop.image != null
}
