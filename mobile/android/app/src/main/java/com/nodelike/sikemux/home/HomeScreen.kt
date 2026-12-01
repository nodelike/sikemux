package com.nodelike.sikemux.home

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import com.nodelike.sikemux.core.ActiveHostSelection
import com.nodelike.sikemux.core.DeviceAccess
import com.nodelike.sikemux.core.HostJoins
import com.nodelike.sikemux.core.HostSnapshot
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.LastNewChatHostStore
import com.nodelike.sikemux.core.LimitsStore
import com.nodelike.sikemux.core.NewChatHostCandidate
import com.nodelike.sikemux.core.PairedBackdrop
import com.nodelike.sikemux.core.PairedDevice
import com.nodelike.sikemux.core.ProjectInfo
import com.nodelike.sikemux.core.resolveDefaultNewChatCore
import com.nodelike.sikemux.core.summarizeHostStatus
import com.nodelike.sikemux.design.PaneBackdrop
import com.nodelike.sikemux.design.SikemuxPalette
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.updates.UpdatePill
import com.nodelike.sikemux.updates.UpdateState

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
    backEnabled: Boolean = true,
    accountButton: (@Composable () -> Unit)? = null,
    asksTabContent: (@Composable (hosts: List<UnifiedHostEntry>, singleCore: String?, scope: ProjectInfo?) -> Unit)? =
        null,
    artifactsTabContent: (
        @Composable (hosts: List<UnifiedHostEntry>, singleCore: String?, scope: ProjectInfo?) -> Unit
    )? = null,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val pairedState by hub.paired.collectAsState()
    val selection by hub.selection.collectAsState()
    val snapshots by hub.snapshots.collectAsState()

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
        remember(devices, snapshots, accountState.hosts) {
            buildHostEntries(devices, snapshots, accountState.hosts)
        }
    val unpaired =
        remember(accountState.hosts, devices) {
            val pairedSet = devices.mapTo(HashSet()) { it.core }
            accountState.hosts.filter { it.key !in pairedSet }
        }
    val renderAccountButton: @Composable () -> Unit =
        accountButton ?: {
            DefaultAvatarButton(
                label = accountState.accountLabel,
                imageUrl = accountState.accountImageUrl,
                onClick = callbacks.onOpenAccount,
            )
        }

    if (hostEntries.isEmpty()) {
        EmptyHome(
            unpaired = unpaired,
            loaded = accountState.loaded,
            problem = accountState.problem,
            accountLabel = accountState.accountLabel,
            hostJoins = hostJoins,
            callbacks = callbacks,
            updateState = updateState,
            dismissedUpdateVersionCode = dismissedUpdateVersionCode,
            modifier = modifier,
            accountButton = renderAccountButton,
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
        backEnabled = backEnabled,
        callbacks = callbacks,
        accountButton = renderAccountButton,
        asksTabContent = asksTabContent,
        artifactsTabContent = artifactsTabContent,
        modifier = modifier,
    )
}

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
    backEnabled: Boolean,
    callbacks: HomeCallbacks,
    accountButton: @Composable () -> Unit,
    asksTabContent: (@Composable (hosts: List<UnifiedHostEntry>, singleCore: String?, scope: ProjectInfo?) -> Unit)?,
    artifactsTabContent: (
        @Composable (hosts: List<UnifiedHostEntry>, singleCore: String?, scope: ProjectInfo?) -> Unit
    )?,
    modifier: Modifier = Modifier,
) {
    val joinStates by (hostJoins?.states?.collectAsState() ?: remember { mutableStateOf(emptyMap()) })
    var selectedUnpairedKey by remember { mutableStateOf<String?>(null) }
    PromotePairedSelection(selectedUnpairedKey, hostEntries, hub) { selectedUnpairedKey = null }

    val singleHost = hostEntries.size == 1 && unpaired.isEmpty()
    val selectedCore = resolveSelectedCore(hostEntries, unpaired, selection, selectedUnpairedKey)
    val selectedUnpaired = selectedCore?.let { key -> unpaired.firstOrNull { it.key == key } }
    val keptCores = rememberKeptCores(selectedCore, selectedUnpaired == null, hostEntries)

    var searchingCore by remember { mutableStateOf<String?>(null) }
    var hostsSheetOpen by remember { mutableStateOf(false) }
    var limitsSheetOpen by remember { mutableStateOf(false) }
    var manageHostCore by remember { mutableStateOf<String?>(null) }

    val activeEntry = selectedCore?.let { c -> hostEntries.firstOrNull { it.core == c } }
    val activePalette = rememberActiveHostPalette(activeEntry)
    val activeBackdrop = activeEntry?.device?.backdrop
    val activeBackdropLook = remember(activeBackdrop?.look) { resolveBackdropLook(activeBackdrop?.look) }
    val fullAccessHosts = remember(hostEntries) { hostEntries.filter { it.device.access == DeviceAccess.FULL } }

    fun selectHostCore(nextCore: String?) {
        searchingCore = null
        selectedUnpairedKey = applyHostSelection(nextCore, unpaired, hub)
    }

    SikemuxTheme(palette = activePalette) {
        Box(modifier = modifier.fillMaxSize().background(SikemuxTheme.palette.ground)) {
            if (shouldRenderBackdrop(activeEntry, activeBackdrop)) {
                PaneBackdrop(imagePath = activeBackdrop?.image?.uri, look = activeBackdropLook)
            }

            Column(modifier = Modifier.fillMaxSize().statusBarsPadding()) {
                HomeTopBar(
                    singleHost = singleHost,
                    activeEntry = activeEntry,
                    searching = searchingCore != null && searchingCore == selectedCore,
                    onSearch = { if (selectedCore != null) searchingCore = selectedCore },
                    onOpenHosts = {
                        manageHostCore = null
                        hostsSheetOpen = true
                    },
                    limitsStore = limitsStore,
                    onOpenLimits = { limitsSheetOpen = true },
                    accountButton = accountButton,
                )

                if (!singleHost) {
                    HostSwitcher(
                        hosts = hostEntries,
                        unpaired = unpaired,
                        joinStates = joinStates,
                        selectedCore = selectedCore,
                        onSelect = ::selectHostCore,
                        onOpenHosts = {
                            manageHostCore = null
                            hostsSheetOpen = true
                        },
                        onManageHost = { device ->
                            manageHostCore = device.core
                            hostsSheetOpen = true
                        },
                    )
                }

                UpdatePill(
                    state = updateState,
                    onAction = callbacks.onUpdateAction,
                    dismissedVersionCode = dismissedUpdateVersionCode,
                    onDismiss = callbacks.onUpdateDismiss,
                    modifier =
                        Modifier
                            .fillMaxWidth()
                            .padding(horizontal = SikemuxSpace.s4, vertical = SikemuxSpace.s1),
                )

                val onNewChatAll: (() -> Unit)? =
                    if (fullAccessHosts.isNotEmpty()) {
                        {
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
                                callbacks.onOpenNewChat(targetCore, null)
                            }
                        }
                    } else {
                        null
                    }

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
                    initialTab = initialTab,
                    backEnabled = backEnabled && !hostsSheetOpen && !limitsSheetOpen,
                    callbacks = callbacks,
                    onNewChatAll = onNewChatAll,
                    onCloseSearch = { searchingCore = null },
                    asksTabContent = asksTabContent,
                    artifactsTabContent = artifactsTabContent,
                    modifier = Modifier.weight(1f).fillMaxWidth(),
                )
            }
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

@Composable
private fun PromotePairedSelection(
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
private fun rememberKeptCores(
    selectedCore: String?,
    isPaired: Boolean,
    hostEntries: List<UnifiedHostEntry>,
): List<String> {
    val visited = remember { mutableStateListOf<String>() }
    if (selectedCore != null && isPaired && selectedCore !in visited) visited.add(selectedCore)
    return visited.filter { c -> hostEntries.any { it.core == c } }
}

@Composable
private fun rememberActiveHostPalette(activeEntry: UnifiedHostEntry?): SikemuxPalette =
    remember(activeEntry?.device?.palette, activeEntry?.view?.workspace?.palette) {
        SikemuxPalette.fromPublished(activeEntry?.view?.workspace?.palette ?: activeEntry?.device?.palette)
    }

private fun applyHostSelection(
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

private fun buildHostEntries(
    devices: List<PairedDevice>,
    snapshots: Map<String, HostSnapshot>,
    accountHosts: List<AccountHostInfo>,
): List<UnifiedHostEntry> {
    val accountByKey = accountHosts.associateBy { it.key }
    return devices.map { device ->
        val snapshot = snapshots[device.core] ?: HostSnapshot(core = device.core)
        val status = summarizeHostStatus(snapshot, device)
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

private fun resolveSelectedCore(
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

private fun shouldRenderBackdrop(
    activeEntry: UnifiedHostEntry?,
    backdrop: PairedBackdrop?,
): Boolean {
    if (activeEntry == null) return false
    return backdrop == null || backdrop.texture || backdrop.image != null
}
