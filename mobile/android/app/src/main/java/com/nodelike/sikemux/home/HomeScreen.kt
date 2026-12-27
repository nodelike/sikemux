package com.nodelike.sikemux.home

import androidx.activity.compose.BackHandler
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import com.nodelike.sikemux.core.ActiveHostSelection
import com.nodelike.sikemux.core.DeviceAccess
import com.nodelike.sikemux.core.HostJoins
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.LastNewChatHostStore
import com.nodelike.sikemux.core.LimitsStore
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics
import com.nodelike.sikemux.updates.UpdateState
import kotlinx.coroutines.delay

@Composable
fun HomeScreen(
    hub: Hub,
    accountState: AccountHostsState,
    callbacks: HomeCallbacks,
    modifier: Modifier = Modifier,
    hostJoins: HostJoins? = null,
    limitsStore: LimitsStore? = null,
    updateState: UpdateState = UpdateState.Idle,
    dismissedUpdateVersionCode: Int = 0,
    initialTab: HomeTab = HomeTab.Agents,
    onTabChange: (HomeTab) -> Unit = {},
    artifactRefs: List<SidebarArtifactRef> = emptyList(),
    backEnabled: Boolean = true,
    asksTabContent: (
        @Composable (hosts: List<UnifiedHostEntry>, singleCore: String?, scope: SidebarProject?) -> Unit
    )? = null,
    artifactsTabContent: (
        @Composable (hosts: List<UnifiedHostEntry>, singleCore: String?, scope: SidebarProject?) -> Unit
    )? = null,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val pairedState by hub.paired.collectAsState()
    val selection by hub.selection.collectAsState()
    val snapshots by hub.snapshots.collectAsState()
    val phoneOffline by hub.phoneOffline.collectAsState()

    val foldedStore = remember(context) { FoldedGroupsStore.create(context) }
    val lastHostStore = remember(context) { LastNewChatHostStore(context) }
    val toast = remember(scope) { AwayToastController(scope) }

    val devices = pairedState.devices
    val deviceCores = remember(devices) { devices.map { it.core } }
    DisposableEffect(hub, deviceCores) {
        val watches = deviceCores.map { hub.watch(it) }
        onDispose { watches.forEach { it.close() } }
    }

    val hostEntries =
        remember(devices, snapshots, accountState.hosts, phoneOffline) {
            buildHostEntries(devices, snapshots, accountState.hosts, phoneOffline)
        }
    val unpaired =
        remember(accountState.hosts, devices) {
            val pairedSet = devices.mapTo(HashSet()) { it.core }
            accountState.hosts.filter { it.key !in pairedSet }
        }

    if (hostEntries.isEmpty()) {
        EmptyHome(
            unpaired = unpaired,
            servers = accountState.servers,
            loaded = accountState.loaded,
            problem = accountState.problem,
            accountLabel = accountState.accountLabel,
            hostJoins = hostJoins,
            callbacks = callbacks,
            updateState = updateState,
            dismissedUpdateVersionCode = dismissedUpdateVersionCode,
            modifier = modifier,
        )
        return
    }

    HomePairedContent(
        hostEntries = hostEntries,
        selection = selection,
        unpaired = unpaired,
        accountState = accountState,
        hub = hub,
        hostJoins = hostJoins,
        limitsStore = limitsStore,
        foldedStore = foldedStore,
        lastHostStore = lastHostStore,
        toast = toast,
        updateState = updateState,
        dismissedUpdateVersionCode = dismissedUpdateVersionCode,
        initialTab = initialTab,
        onTabChange = onTabChange,
        artifactRefs = artifactRefs,
        backEnabled = backEnabled,
        callbacks = callbacks,
        asksTabContent = asksTabContent,
        artifactsTabContent = artifactsTabContent,
        modifier = modifier,
    )
}

private fun homeSidebarGestureEnabled(
    searching: Boolean,
    sheetsClosed: Boolean,
    tab: HomeTab,
): Boolean = !searching && sheetsClosed && tab != HomeTab.Asks

internal fun shouldShowHomeChrome(
    tab: HomeTab,
    searching: Boolean,
    unpaired: AccountHostInfo?,
): Boolean = tab != HomeTab.Asks || searching || unpaired != null

internal fun shouldShowHomeCorner(
    tab: HomeTab,
    searching: Boolean,
    unpaired: AccountHostInfo?,
    pendingAsks: Int,
    hasNewChat: Boolean,
): Boolean = !searching && unpaired == null && tab != HomeTab.Asks && (pendingAsks > 0 || hasNewChat)

@Composable
private fun HomePairedContent(
    hostEntries: List<UnifiedHostEntry>,
    selection: ActiveHostSelection,
    unpaired: List<AccountHostInfo>,
    accountState: AccountHostsState,
    hub: Hub,
    hostJoins: HostJoins?,
    limitsStore: LimitsStore?,
    foldedStore: FoldedGroupsStore,
    lastHostStore: LastNewChatHostStore,
    toast: AwayToastController,
    updateState: UpdateState,
    dismissedUpdateVersionCode: Int,
    initialTab: HomeTab,
    onTabChange: (HomeTab) -> Unit,
    artifactRefs: List<SidebarArtifactRef>,
    backEnabled: Boolean,
    callbacks: HomeCallbacks,
    asksTabContent: (@Composable (hosts: List<UnifiedHostEntry>, singleCore: String?, scope: SidebarProject?) -> Unit)?,
    artifactsTabContent: (
        @Composable (hosts: List<UnifiedHostEntry>, singleCore: String?, scope: SidebarProject?) -> Unit
    )?,
    modifier: Modifier = Modifier,
) {
    val haptics = LocalHaptics.current
    val joinStates by (hostJoins?.states?.collectAsState() ?: remember { mutableStateOf(emptyMap()) })
    var selectedUnpairedKey by remember { mutableStateOf<String?>(null) }
    PromotePairedSelection(selectedUnpairedKey, hostEntries, hub) { selectedUnpairedKey = null }

    val singleHost = hostEntries.size == 1 && unpaired.isEmpty()
    val selectedCore = resolveSelectedCore(hostEntries, unpaired, selection, selectedUnpairedKey)
    val selectedUnpaired = selectedCore?.let { key -> unpaired.firstOrNull { it.key == key } }
    val keptCores = rememberKeptCores(selectedCore, selectedUnpaired == null, hostEntries)

    var activeTab by rememberSaveable { mutableStateOf(initialTab) }
    LaunchedEffect(initialTab) { activeTab = initialTab }

    fun selectTab(next: HomeTab) {
        activeTab = next
        onTabChange(next)
    }

    var drawerOpen by remember { mutableStateOf(false) }
    var unifiedProjectKey by remember { mutableStateOf<String?>(null) }
    var searchingCore by remember { mutableStateOf<String?>(null) }
    var hostsSheetOpen by remember { mutableStateOf(false) }
    var limitsSheetOpen by remember { mutableStateOf(false) }
    var manageHostCore by remember { mutableStateOf<String?>(null) }

    val activeEntry = selectedCore?.let { c -> hostEntries.firstOrNull { it.core == c } }
    val activePalette = rememberActiveHostPalette(activeEntry)
    val fullAccessHosts = remember(hostEntries) { hostEntries.filter { it.device.access == DeviceAccess.FULL } }
    var snoozeTick by remember { mutableIntStateOf(0) }
    val nextSnoozeExpiryMs =
        remember(hostEntries, activeEntry, snoozeTick) { nextHostSnoozeExpiryMs(hostEntries, activeEntry) }
    LaunchedEffect(nextSnoozeExpiryMs) {
        val expiry = nextSnoozeExpiryMs ?: return@LaunchedEffect
        delay((expiry - System.currentTimeMillis()).coerceAtLeast(0L) + 1L)
        snoozeTick += 1
    }
    val sidebarData =
        rememberHomeSidebarData(
            hostEntries = hostEntries,
            activeEntry = activeEntry,
            servers = accountState.servers,
            unpaired = unpaired,
            joinStates = joinStates,
            selectedCore = selectedCore,
            singleHost = singleHost,
            unifiedProjectKey = unifiedProjectKey,
            artifactRefs = artifactRefs,
            snoozeTick = snoozeTick,
        )
    val selectedProject = sidebarData.selectedProject
    val pendingAsksCount = sidebarData.pendingAsksCount

    val isSearching = searchingCore != null && searchingCore == selectedCore
    val sheetsClosed = !hostsSheetOpen && !limitsSheetOpen
    val contentBackEnabled = backEnabled && !drawerOpen && sheetsClosed
    val onNewChat =
        resolveNewChatAction(
            activeEntry = activeEntry,
            selectedUnpaired = selectedUnpaired,
            fullAccessHosts = fullAccessHosts,
            selectedProject = selectedProject,
            lastHostStore = lastHostStore,
            onOpenNewChat = callbacks.onOpenNewChat,
        )

    fun selectHostCore(nextCore: String?) {
        searchingCore = null
        selectedUnpairedKey = applyHostSelection(nextCore, unpaired, hub)
    }

    fun selectProject(nextKey: String?) {
        val core = activeEntry?.core
        if (core != null) hub.updateOptimistic(core) { it.copy(project = nextKey) } else unifiedProjectKey = nextKey
    }

    BackHandler(enabled = contentBackEnabled && !isSearching && activeTab != HomeTab.Agents) {
        haptics.tabSwitch()
        selectTab(HomeTab.Agents)
    }

    val cornerClearance = rememberHomeCornerClearance()

    val sidebarActions =
        HomeSidebarActions(
            onOpenChange = { drawerOpen = it },
            onSelectTab = ::selectTab,
            onSelectProject = ::selectProject,
            onSelectHost = ::selectHostCore,
            onNewChat = onNewChat,
            onOpenAgent = { core, agentId -> callbacks.onOpenChat(core, agentId, null) },
            onOpenHosts = {
                manageHostCore = null
                hostsSheetOpen = true
            },
            onOpenSettings = callbacks.onOpenAccount,
        )

    SikemuxTheme(palette = activePalette) {
        HomeSidebarOverlay(
            open = drawerOpen,
            activeTab = activeTab,
            data = sidebarData.data,
            hub = hub,
            gestureEnabled = homeSidebarGestureEnabled(isSearching, sheetsClosed, activeTab),
            backEnabled = backEnabled && sheetsClosed,
            actions = sidebarActions,
            modifier = modifier,
        ) {
            HomeMainSurface(
                hostEntries = hostEntries,
                unpaired = unpaired,
                joinStates = joinStates,
                singleHost = singleHost,
                selectedCore = selectedCore,
                selectedUnpaired = selectedUnpaired,
                keptCores = keptCores,
                activeEntry = activeEntry,
                activeTab = activeTab,
                selectedProject = selectedProject,
                pendingAsksCount = pendingAsksCount,
                isSearching = isSearching,
                searchingCore = searchingCore,
                cornerClearance = cornerClearance,
                hub = hub,
                hostJoins = hostJoins,
                limitsStore = limitsStore,
                foldedStore = foldedStore,
                toast = toast,
                updateState = updateState,
                dismissedUpdateVersionCode = dismissedUpdateVersionCode,
                backEnabled = contentBackEnabled,
                callbacks = callbacks,
                onOpenSidebar = { drawerOpen = true },
                onSelectHost = ::selectHostCore,
                onSelectProject = ::selectProject,
                onSelectTab = ::selectTab,
                onStartSearch = { searchingCore = selectedCore },
                onCloseSearch = { searchingCore = null },
                onOpenHosts = {
                    manageHostCore = null
                    hostsSheetOpen = true
                },
                onManageHost = { device ->
                    manageHostCore = device.core
                    hostsSheetOpen = true
                },
                onOpenLimits = { limitsSheetOpen = true },
                onNewChat = onNewChat,
                asksTabContent = asksTabContent,
                artifactsTabContent = artifactsTabContent,
            )
        }

        HomePairedSheets(
            hostsSheetOpen = hostsSheetOpen,
            limitsSheetOpen = limitsSheetOpen,
            hostEntries = hostEntries,
            accountState = accountState,
            selectedCore = selectedCore,
            manageHostCore = manageHostCore,
            hub = hub,
            hostJoins = hostJoins,
            limitsStore = limitsStore,
            callbacks = callbacks,
            onSelectHost = ::selectHostCore,
            onDismissHosts = {
                hostsSheetOpen = false
                manageHostCore = null
            },
            onDismissLimits = { limitsSheetOpen = false },
        )
    }
}
