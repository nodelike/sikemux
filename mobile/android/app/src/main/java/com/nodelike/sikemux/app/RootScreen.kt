package com.nodelike.sikemux.app

import android.app.Activity
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.clearAndSetSemantics
import com.nodelike.sikemux.artifacts.ArtifactHosts
import com.nodelike.sikemux.artifacts.ArtifactsTab
import com.nodelike.sikemux.asks.CallsTab
import com.nodelike.sikemux.auth.AccountProfile
import com.nodelike.sikemux.auth.AccountState
import com.nodelike.sikemux.auth.Registration
import com.nodelike.sikemux.auth.WireDevice
import com.nodelike.sikemux.core.problemOf
import com.nodelike.sikemux.design.LocalAnimationsActive
import com.nodelike.sikemux.design.PauseBackdropEffect
import com.nodelike.sikemux.design.rememberLifecycleResumed
import com.nodelike.sikemux.home.AccountHostInfo
import com.nodelike.sikemux.home.AccountHostsState
import com.nodelike.sikemux.home.HomeCallbacks
import com.nodelike.sikemux.home.HomeScreen
import com.nodelike.sikemux.home.HomeTab
import com.nodelike.sikemux.home.SidebarArtifactRef
import com.nodelike.sikemux.lock.LockCover
import com.nodelike.sikemux.notify.NotifySettingsSheet
import com.nodelike.sikemux.settings.AccountSheet
import com.nodelike.sikemux.settings.PlaybookSheet
import com.nodelike.sikemux.share.ShareChatScreen
import com.nodelike.sikemux.stash.StashAdd
import com.nodelike.sikemux.stash.StashAddLink
import com.nodelike.sikemux.stash.StashAddText
import com.nodelike.sikemux.stash.StashPicker
import com.nodelike.sikemux.updates.UpdateState
import com.nodelike.sikemux.voice.LocalVoiceStore
import com.nodelike.sikemux.voice.VoiceDockedHost
import com.nodelike.sikemux.voice.VoiceOverlayHost
import kotlinx.coroutines.launch

@Composable
internal fun RootScreen(
    container: AppContainer,
    activity: Activity,
    onCallSecure: (Boolean) -> Unit,
) {
    val updateRequired by container.relayDirectory.updateRequired.collectAsState()
    val updateState by container.updateController.state.collectAsState()
    val accountState by container.accountStore.state.collectAsState()
    val showcaseMode by container.showcaseMode.collectAsState()
    val stack by container.router.stack.collectAsState()
    val currentRoute = stack.lastOrNull() ?: Route.Home
    val resumed = rememberLifecycleResumed()

    CompositionLocalProvider(LocalAnimationsActive provides resumed, LocalVoiceStore provides container.voiceStore) {
        when {
            updateRequired != null && !showcaseMode ->
                UpdateRequiredScreen(updateRequired!!, updateState) {
                    container.updateController.startDownloadOrInstall(activity)
                }
            currentRoute is Route.ShareChat -> ShareChatRoute(currentRoute, container)
            !showcaseMode && accountState !is AccountState.SignedIn -> AccountGate(accountState, container)
            else ->
                LockCover(store = container.lockStore) {
                    AuthenticatedApp(
                        container = container,
                        activity = activity,
                        signedIn = accountState as? AccountState.SignedIn,
                        showcaseMode = showcaseMode,
                        currentRoute = currentRoute,
                        updateState = updateState,
                        onCallSecure = onCallSecure,
                    )
                }
        }
    }
}

@Composable
internal fun ShareChatRoute(
    route: Route.ShareChat,
    container: AppContainer,
) {
    val context = LocalContext.current
    BackHandler { container.router.pop() }
    ShareChatScreen(
        shareId = route.shareId,
        key = route.key,
        tokenProvider = container.accountStore::token,
        onBack = { container.router.pop() },
        onOpenUrl = { url -> openExternalUrl(context, url) },
        onSaveImage = { img, name -> saveImageToGallery(context, img, name) },
        onShareImage = { img, name -> shareImageBitmap(context, img, name) },
        httpClient = container.httpClient,
        apiUrl = container.accountStore.config.apiUrl,
        chatDetail = container.chatDetailStore,
    )
}

@Composable
private fun AuthenticatedApp(
    container: AppContainer,
    activity: Activity,
    signedIn: AccountState.SignedIn?,
    showcaseMode: Boolean,
    currentRoute: Route,
    updateState: UpdateState,
    onCallSecure: (Boolean) -> Unit,
) {
    val activeTab by container.router.activeTab.collectAsState()
    val accountSheetOpen by container.router.accountSheetOpen.collectAsState()
    val notifySheetOpen by container.router.notifySheetOpen.collectAsState()
    val stashSheetOpen by container.router.stashSheetOpen.collectAsState()
    val playbookCore by container.router.playbookSheetCore.collectAsState()

    val anySheetOpen = accountSheetOpen || notifySheetOpen || stashSheetOpen || playbookCore != null
    BackHandler(enabled = anySheetOpen) { container.router.pop() }
    VoiceDockedHost(container.voiceStore, hostThemes(container)) {
        RouteContent(
            currentRoute = currentRoute,
            anySheetOpen = anySheetOpen,
            container = container,
            activity = activity,
            signedIn = signedIn,
            showcaseMode = showcaseMode,
            activeTab = activeTab,
            updateState = updateState,
            onCallSecure = onCallSecure,
        )
    }
    AppOverlays(
        container = container,
        activity = activity,
        signedIn = signedIn,
        accountSheetOpen = accountSheetOpen,
        notifySheetOpen = notifySheetOpen,
        stashSheetOpen = stashSheetOpen,
        playbookCore = playbookCore,
    )
}

@Composable
private fun RouteContent(
    currentRoute: Route,
    anySheetOpen: Boolean,
    container: AppContainer,
    activity: Activity,
    signedIn: AccountState.SignedIn?,
    showcaseMode: Boolean,
    activeTab: HomeTab,
    updateState: UpdateState,
    onCallSecure: (Boolean) -> Unit,
) {
    val goBack: () -> Unit = remember(container) { { container.router.pop() } }
    val overlay = currentRoute != Route.Home && currentRoute != Route.SignIn
    val parentAnimations = LocalAnimationsActive.current
    PauseBackdropEffect(active = overlay)
    Box(Modifier.fillMaxSize()) {
        Box(if (overlay) Modifier.fillMaxSize().clearAndSetSemantics {} else Modifier.fillMaxSize()) {
            CompositionLocalProvider(LocalAnimationsActive provides (parentAnimations && !overlay)) {
                HomeRoute(
                    container = container,
                    activity = activity,
                    signedIn = signedIn,
                    showcaseMode = showcaseMode,
                    activeTab = activeTab,
                    updateState = updateState,
                    backEnabled = !overlay && !anySheetOpen,
                )
            }
        }
        OverlayRouteContainer(
            currentRoute = currentRoute,
            overlay = overlay,
            predictiveBackEnabled = overlay && !anySheetOpen,
            container = container,
            goBack = goBack,
            onCallSecure = onCallSecure,
        )
    }
}

@Composable
private fun AppOverlays(
    container: AppContainer,
    activity: Activity,
    signedIn: AccountState.SignedIn?,
    accountSheetOpen: Boolean,
    notifySheetOpen: Boolean,
    stashSheetOpen: Boolean,
    playbookCore: String?,
) {
    val scope = rememberCoroutineScope()
    val snapshots by container.hub.snapshots.collectAsState()
    val attentionCore =
        remember(snapshots) { snapshots.entries.firstOrNull { it.value.view?.attention != null }?.key }
    var pendingNewDevice by remember { mutableStateOf<WireDevice?>(null) }
    var removeProblem by remember { mutableStateOf<String?>(null) }
    LaunchedEffect(container.accountStore) {
        container.accountStore.newDevices.collect { pendingNewDevice = it }
    }

    if (accountSheetOpen) {
        val profile = signedIn?.profile ?: AccountProfile("showcase", "Demo User", null, "Showcase", false)
        AccountSheet(
            profile = profile,
            registration = signedIn?.registration ?: Registration.Registered,
            actions = container.accountActions,
            lock = container.lockStore,
            updates = container.updateController.state,
            haptics = container.hapticsPref,
            crashReports = container.crashReports,
            onNotifications = container.router::openNotifySheet,
            onPlaybook = attentionCore?.let { core -> { container.router.openPlaybookSheet(core) } },
            chatDetail = container.chatDetailStore,
            voice = container.voiceStore,
            onCheckUpdates = container.updateController::checkNow,
            onUpdate = { container.updateController.startDownloadOrInstall(activity) },
            onDelete = {
                container.router.closeAccountSheet()
                container.router.push(Route.DeleteAccount)
            },
            onClose = container.router::closeAccountSheet,
            onOpened = container.updateController::onAccountSheetOpened,
        )
    }
    if (playbookCore != null) {
        PlaybookSheet(container.hub, playbookCore, null, container.router::closePlaybookSheet)
    }
    if (notifySheetOpen) {
        NotifySettingsSheet(
            prefs = container.notifyPrefs,
            switch = container.notifySwitch,
            agentName = container::agentNameFor,
            onClose = container.router::closeNotifySheet,
        )
    }
    if (stashSheetOpen) {
        val context = LocalContext.current
        StashPicker(
            store = container.stashStore,
            chosen = emptyList(),
            onToggle = {},
            onAddNew = null,
            onClose = container.router::closeStashSheet,
            manageOnly = true,
            onOpenUrl = { url -> openExternalUrl(context, url) },
            onAddQuickText = { entry ->
                val link = entry.startsWith("http://", true) || entry.startsWith("https://", true)
                val add =
                    if (link) StashAdd.Link(StashAddLink(entry)) else StashAdd.Text(StashAddText(entry))
                container.stashApi.add(add)
                container.stashStore.refresh()
            },
        )
    }
    pendingNewDevice?.let { device ->
        NewDeviceDialog(
            device = device,
            onKeep = { pendingNewDevice = null },
            onRemove = {
                pendingNewDevice = null
                scope.launch {
                    runCatching { container.accountStore.api.removeDevice(device.key) }
                        .onFailure { removeProblem = problemOf(it) }
                }
            },
        )
    }
    removeProblem?.let { RemoveDeviceFailedDialog(problem = it, onDismiss = { removeProblem = null }) }
    VoiceOverlayHost(container.voiceStore, hostThemes(container))
}

@Composable
private fun HomeRoute(
    container: AppContainer,
    activity: Activity,
    signedIn: AccountState.SignedIn?,
    showcaseMode: Boolean,
    activeTab: HomeTab,
    updateState: UpdateState,
    backEnabled: Boolean,
) {
    val accountHostsState =
        remember(signedIn, showcaseMode) {
            if (signedIn == null) {
                AccountHostsState(loaded = showcaseMode, accountLabel = if (showcaseMode) "Demo" else null)
            } else {
                AccountHostsState(
                    hosts =
                        signedIn.hosts.hosts.map {
                            AccountHostInfo(
                                key = it.key,
                                name = it.name.takeIf(String::isNotBlank) ?: it.key.take(8),
                                platform = it.platform,
                            )
                        },
                    loaded = signedIn.hosts.loaded,
                    problem = signedIn.hosts.problem,
                    accountLabel = signedIn.profile.name,
                    accountImageUrl = signedIn.profile.imageUrl,
                )
            }
        }
    val dismissedUpdateVersionCode by container.updateController.dismissedVersionCode.collectAsState()
    val callbacks =
        remember(container, activity) {
            HomeCallbacks(
                onOpenChat = { core, agentId, find -> container.router.push(Route.Chat(core, agentId, find)) },
                onOpenTerminal = { core, session, title ->
                    container.router.push(Route.Terminal(core, session, title))
                },
                onOpenNewChat = { core, projectId -> container.router.push(Route.NewChat(core, projectId)) },
                onOpenAsk = { core, callId -> container.router.push(Route.Call(core, callId)) },
                onOpenArtifact = { core, pageId -> container.router.push(Route.Artifact(core, pageId)) },
                onOpenAccount = container.router::openAccountSheet,
                onOpenPairing = { core -> container.router.push(Route.Pairing(core)) },
                onOpenHostSignIn = { code -> container.router.push(Route.HostSignIn(code)) },
                onRetryAccountHosts = container.accountStore.hosts::retry,
                onUpdateAction = { container.updateController.startDownloadOrInstall(activity) },
                onUpdateDismiss = container.updateController::dismissBanner,
            )
        }
    val artifactLists by container.artifactStore.lists.collectAsState()
    val artifactRefs =
        remember(artifactLists) {
            artifactLists.values
                .asSequence()
                .flatMap { it.items.asSequence() }
                .distinctBy { it.key }
                .map { SidebarArtifactRef(core = it.core, id = it.id, project = it.project) }
                .toList()
        }
    HomeScreen(
        hub = container.hub,
        accountState = accountHostsState,
        callbacks = callbacks,
        hostJoins = if (showcaseMode) null else container.hostJoins,
        limitsStore = container.limitsStore,
        updateState = updateState,
        dismissedUpdateVersionCode = dismissedUpdateVersionCode,
        initialTab = activeTab,
        onTabChange = container.router::selectTab,
        artifactRefs = artifactRefs,
        backEnabled = backEnabled,
        asksTabContent = { _, singleCore, project ->
            CallsTab(
                hub = container.hub,
                store = container.callStore,
                onOpen = { core, callId -> container.router.push(Route.Call(core, callId)) },
                onOpenChat = { core, agentId -> container.router.push(Route.Chat(core, agentId)) },
                onOpenArtifact = { core, pageId, title -> container.router.push(Route.Artifact(core, pageId, title)) },
                core = singleCore,
                projectPath = if (singleCore != null) project?.primaryProject?.path else null,
                projectPaths = if (singleCore == null) project?.allPaths?.takeIf { it.isNotEmpty() } else null,
                hostFiles = container.hostFiles,
                onOpenPlaybook = container.router::openPlaybookSheet,
                onBack = { container.router.selectTab(HomeTab.Agents) },
            )
        },
        artifactsTabContent = { hosts, singleCore, project ->
            val artifactHosts =
                remember(hosts, singleCore, project) {
                    val names =
                        if (singleCore != null) {
                            mapOf(singleCore to (hosts.firstOrNull { it.core == singleCore }?.name ?: "Host"))
                        } else {
                            hosts.associate { it.core to it.name }
                        }
                    val projectByCore =
                        if (singleCore == null && project != null) {
                            project.pathsByCore.mapNotNull { (c, p) -> p.firstOrNull()?.let { c to it } }.toMap()
                        } else {
                            emptyMap()
                        }
                    ArtifactHosts(
                        names = names,
                        project = if (singleCore != null) project?.primaryProject?.path else null,
                        projectName = project?.name,
                        projectByCore = projectByCore,
                    )
                }
            ArtifactsTab(
                store = container.artifactStore,
                hosts = artifactHosts,
                onOpen = { item -> container.router.push(Route.Artifact(item.core, item.id, item.title)) },
            )
        },
    )
}
