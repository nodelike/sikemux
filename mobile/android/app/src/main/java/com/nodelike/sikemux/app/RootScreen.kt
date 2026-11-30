package com.nodelike.sikemux.app

import android.app.Activity
import androidx.activity.compose.BackHandler
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalContext
import com.nodelike.sikemux.artifacts.ArtifactHosts
import com.nodelike.sikemux.artifacts.ArtifactItem
import com.nodelike.sikemux.artifacts.ArtifactLife
import com.nodelike.sikemux.artifacts.ArtifactScreen
import com.nodelike.sikemux.artifacts.ArtifactsTab
import com.nodelike.sikemux.asks.CallScreen
import com.nodelike.sikemux.asks.CallsTab
import com.nodelike.sikemux.auth.AccountProfile
import com.nodelike.sikemux.auth.AccountState
import com.nodelike.sikemux.auth.Checking
import com.nodelike.sikemux.auth.DeleteAccountScreen
import com.nodelike.sikemux.auth.FarewellScreen
import com.nodelike.sikemux.auth.FoldScreen
import com.nodelike.sikemux.auth.HostSignInScreen
import com.nodelike.sikemux.auth.Registration
import com.nodelike.sikemux.auth.RestoreAccountScreen
import com.nodelike.sikemux.auth.SignInScreen
import com.nodelike.sikemux.auth.WelcomeScreen
import com.nodelike.sikemux.auth.WireDevice
import com.nodelike.sikemux.home.AccountHostInfo
import com.nodelike.sikemux.home.AccountHostsState
import com.nodelike.sikemux.home.HomeCallbacks
import com.nodelike.sikemux.home.HomeScreen
import com.nodelike.sikemux.home.HomeTab
import com.nodelike.sikemux.home.PairingScreen
import com.nodelike.sikemux.lock.LockCover
import com.nodelike.sikemux.notify.NotifySettingsSheet
import com.nodelike.sikemux.settings.AccountSheet
import com.nodelike.sikemux.share.ShareChatScreen
import com.nodelike.sikemux.stash.StashPicker
import com.nodelike.sikemux.updates.UpdateState
import kotlinx.coroutines.launch

@Composable
internal fun RootScreen(
    container: AppContainer,
    activity: Activity,
    onCallSecure: (Boolean) -> Unit,
) {
    val updateRequired by container.relayDirectory.updateRequired.collectAsState()
    val accountState by container.accountStore.state.collectAsState()
    val showcaseMode by container.showcaseMode.collectAsState()
    val stack by container.router.stack.collectAsState()
    val currentRoute = stack.lastOrNull() ?: Route.Home

    when {
        updateRequired != null && !showcaseMode ->
            UpdateRequiredScreen(updateRequired!!) { container.updateController.startDownloadOrInstall(activity) }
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
                    onCallSecure = onCallSecure,
                )
            }
    }
}

@Composable
private fun AccountGate(
    state: AccountState,
    container: AppContainer,
) {
    when (state) {
        AccountState.Loading, is AccountState.Confirming -> Checking()
        is AccountState.Farewell ->
            FarewellScreen(reason = state.reason, onContinue = container.accountStore::dismissFarewell)
        is AccountState.SignedOut -> SignedOutFlow(container)
        is AccountState.Folding -> FoldingFlow(state, container)
        is AccountState.Deleted -> RestoreAccountScreen(container.accountStore, state.deletesAt)
        is AccountState.SignedIn -> Unit
    }
}

@Composable
private fun SignedOutFlow(container: AppContainer) {
    var emailSignIn by remember { mutableStateOf(false) }
    BackHandler(enabled = emailSignIn) { emailSignIn = false }
    if (emailSignIn) {
        SignInScreen(store = container.accountStore, onLeave = { emailSignIn = false })
    } else {
        WelcomeScreen(
            store = container.accountStore,
            providers = container.providerSignIn,
            onEmail = { emailSignIn = true },
        )
    }
}

@Composable
private fun FoldingFlow(
    state: AccountState.Folding,
    container: AppContainer,
) {
    var deleting by remember { mutableStateOf(false) }
    BackHandler(enabled = deleting) { deleting = false }
    if (deleting) {
        DeleteAccountScreen(store = container.accountStore, onBack = { deleting = false })
    } else {
        FoldScreen(store = container.accountStore, step = state.step, onDeleteAccount = { deleting = true })
    }
}

@Composable
private fun ShareChatRoute(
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
    )
}

@Composable
private fun AuthenticatedApp(
    container: AppContainer,
    activity: Activity,
    signedIn: AccountState.SignedIn?,
    showcaseMode: Boolean,
    currentRoute: Route,
    onCallSecure: (Boolean) -> Unit,
) {
    val activeTab by container.router.activeTab.collectAsState()
    val accountSheetOpen by container.router.accountSheetOpen.collectAsState()
    val notifySheetOpen by container.router.notifySheetOpen.collectAsState()
    val stashSheetOpen by container.router.stashSheetOpen.collectAsState()
    val updateState by container.updateController.state.collectAsState()

    val canPop = currentRoute != Route.Home || accountSheetOpen || notifySheetOpen || stashSheetOpen
    BackHandler(enabled = canPop) { container.router.pop() }

    RouteContent(
        currentRoute = currentRoute,
        container = container,
        activity = activity,
        signedIn = signedIn,
        showcaseMode = showcaseMode,
        activeTab = activeTab,
        updateState = updateState,
        onCallSecure = onCallSecure,
    )

    AppOverlays(
        container = container,
        activity = activity,
        signedIn = signedIn,
        accountSheetOpen = accountSheetOpen,
        notifySheetOpen = notifySheetOpen,
        stashSheetOpen = stashSheetOpen,
    )
}

@Composable
private fun RouteContent(
    currentRoute: Route,
    container: AppContainer,
    activity: Activity,
    signedIn: AccountState.SignedIn?,
    showcaseMode: Boolean,
    activeTab: HomeTab,
    updateState: UpdateState,
    onCallSecure: (Boolean) -> Unit,
) {
    val goBack: () -> Unit = { container.router.pop() }
    when (currentRoute) {
        Route.Home, Route.SignIn -> HomeRoute(container, activity, signedIn, showcaseMode, activeTab, updateState)
        is Route.Chat -> ChatHostScreen(currentRoute, container, goBack)
        is Route.NewChat -> NewChatHostScreen(currentRoute, container, goBack)
        is Route.Call ->
            CallScreen(
                store = container.callStore,
                core = currentRoute.core,
                callId = currentRoute.callId,
                onBack = goBack,
                onOpenCall = { core, id -> container.router.replaceTop(Route.Call(core, id)) },
                onOpenChat = { core, agentId -> container.router.push(Route.Chat(core, agentId)) },
                onSecure = onCallSecure,
                hostFiles = container.hostFiles,
            )
        is Route.Artifact ->
            ArtifactScreen(
                store = container.artifactStore,
                item = resolveArtifactItem(container, currentRoute),
                onBack = goBack,
            )
        is Route.Pairing ->
            PairingScreen(
                core = currentRoute.core,
                hub = container.hub,
                identityStore = container.identityStore,
                hostJoins = container.hostJoins,
                onBack = goBack,
                onHostSignInCode = { code -> container.router.push(Route.HostSignIn(code)) },
            )
        is Route.HostSignIn ->
            HostSignInScreen(
                store = container.accountStore,
                onBack = goBack,
                onDone = {
                    container.accountStore.hosts.read()
                    container.router.pop()
                },
            )
        Route.DeleteAccount -> DeleteAccountScreen(container.accountStore, goBack)
        is Route.ShareChat -> ShareChatRoute(currentRoute, container)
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
) {
    val scope = rememberCoroutineScope()
    var pendingNewDevice by remember { mutableStateOf<WireDevice?>(null) }
    LaunchedEffect(container.accountStore) {
        container.accountStore.newDevices.collect { pendingNewDevice = it }
    }

    if (accountSheetOpen) {
        val profile =
            signedIn?.profile
                ?: AccountProfile("showcase", "Demo User", null, "Showcase", false)
        AccountSheet(
            profile = profile,
            registration = signedIn?.registration ?: Registration.Registered,
            actions = container.accountActions,
            lock = container.lockStore,
            updates = container.updateController.state,
            haptics = container.hapticsPref,
            crashReports = container.crashReports,
            onNotifications = container.router::openNotifySheet,
            onUpdate = { container.updateController.startDownloadOrInstall(activity) },
            onDelete = {
                container.router.closeAccountSheet()
                container.router.push(Route.DeleteAccount)
            },
            onClose = container.router::closeAccountSheet,
        )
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
        StashPicker(
            store = container.stashStore,
            chosen = emptyList(),
            onToggle = { container.router.closeStashSheet() },
            onAddNew = { container.router.closeStashSheet() },
            onClose = container.router::closeStashSheet,
        )
    }
    pendingNewDevice?.let { device ->
        NewDeviceDialog(
            device = device,
            onKeep = { pendingNewDevice = null },
            onRemove = {
                pendingNewDevice = null
                scope.launch { runCatching { container.accountStore.api.removeDevice(device.key) } }
            },
        )
    }
}

@Composable
private fun HomeRoute(
    container: AppContainer,
    activity: Activity,
    signedIn: AccountState.SignedIn?,
    showcaseMode: Boolean,
    activeTab: HomeTab,
    updateState: UpdateState,
) {
    val accountHostsState =
        remember(signedIn, showcaseMode) {
            if (signedIn == null) {
                AccountHostsState(loaded = showcaseMode, accountLabel = if (showcaseMode) "Demo" else null)
            } else {
                AccountHostsState(
                    hosts = signedIn.hosts.hosts.map { AccountHostInfo(it.key, it.name ?: it.key.take(8)) },
                    loaded = signedIn.hosts.loaded,
                    problem = signedIn.hosts.problem,
                    accountLabel = signedIn.profile.name,
                )
            }
        }
    val callbacks =
        remember(container, activity) {
            HomeCallbacks(
                onOpenChat = { core, agentId, find -> container.router.push(Route.Chat(core, agentId, find)) },
                onOpenNewChat = { core, projectId -> container.router.push(Route.NewChat(core, projectId)) },
                onOpenAsk = { core, callId -> container.router.push(Route.Call(core, callId)) },
                onOpenArtifact = { core, pageId -> container.router.push(Route.Artifact(core, pageId)) },
                onOpenAccount = container.router::openAccountSheet,
                onOpenPairing = { core -> container.router.push(Route.Pairing(core)) },
                onOpenHostSignIn = { code -> container.router.push(Route.HostSignIn(code)) },
                onRetryAccountHosts = container.accountStore.hosts::retry,
                onUpdateAction = { container.updateController.startDownloadOrInstall(activity) },
            )
        }
    HomeScreen(
        hub = container.hub,
        accountState = accountHostsState,
        callbacks = callbacks,
        hostJoins = if (showcaseMode) null else container.hostJoins,
        updateState = updateState,
        initialTab = activeTab,
        asksTabContent = { _, _, _ ->
            CallsTab(
                store = container.callStore,
                onOpen = { core, callId -> container.router.push(Route.Call(core, callId)) },
            )
        },
        artifactsTabContent = { hosts, singleCore, project ->
            val names =
                if (singleCore != null) {
                    mapOf(singleCore to (hosts.firstOrNull { it.core == singleCore }?.name ?: "Host"))
                } else {
                    hosts.associate { it.core to it.name }
                }
            ArtifactsTab(
                store = container.artifactStore,
                hosts = ArtifactHosts(names, project?.path, project?.name),
                onOpen = { item -> container.router.push(Route.Artifact(item.core, item.id, item.title)) },
            )
        },
    )
}

@Composable
private fun resolveArtifactItem(
    container: AppContainer,
    route: Route.Artifact,
): ArtifactItem {
    val lists by container.artifactStore.lists.collectAsState()
    return remember(lists, route) {
        lists.values
            .asSequence()
            .flatMap { it.items.asSequence() }
            .firstOrNull { it.core == route.core && it.id == route.pageId }
            ?: ArtifactItem(
                core = route.core,
                id = route.pageId,
                title = route.title ?: "Artifact",
                project = null,
                agent = null,
                shownAtMs = System.currentTimeMillis(),
                versions = 0L,
                life = ArtifactLife.Kept,
                shared = null,
            )
    }
}
