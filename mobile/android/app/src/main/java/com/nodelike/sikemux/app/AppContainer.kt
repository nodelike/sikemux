package com.nodelike.sikemux.app

import android.app.Activity
import android.content.Context
import android.graphics.Bitmap
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import com.nodelike.sikemux.BuildConfig
import com.nodelike.sikemux.artifacts.ArtifactChunkCache
import com.nodelike.sikemux.artifacts.ArtifactStore
import com.nodelike.sikemux.artifacts.HubArtifactSource
import com.nodelike.sikemux.asks.CallStore
import com.nodelike.sikemux.auth.AccountStore
import com.nodelike.sikemux.auth.KeystoreSecretStore
import com.nodelike.sikemux.auth.ProviderSignIn
import com.nodelike.sikemux.auth.ServerRegistry
import com.nodelike.sikemux.auth.Servers
import com.nodelike.sikemux.auth.SignedOutCleanup
import com.nodelike.sikemux.auth.accountHttpClient
import com.nodelike.sikemux.chat.composer.DraftStore
import com.nodelike.sikemux.chat.composer.OutboxStore
import com.nodelike.sikemux.core.ActiveHostSelection
import com.nodelike.sikemux.core.AndroidSecureKeyStore
import com.nodelike.sikemux.core.ChatDetailStore
import com.nodelike.sikemux.core.DeviceIdentityStore
import com.nodelike.sikemux.core.DeviceView
import com.nodelike.sikemux.core.HostFiles
import com.nodelike.sikemux.core.HostJoins
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.HubHooks
import com.nodelike.sikemux.core.KeptView
import com.nodelike.sikemux.core.LimitsStore
import com.nodelike.sikemux.core.NetworkChangeKind
import com.nodelike.sikemux.core.NetworkMonitor
import com.nodelike.sikemux.core.OrgLogos
import com.nodelike.sikemux.core.PairedDevice
import com.nodelike.sikemux.core.PairedStore
import com.nodelike.sikemux.core.RelayDirectory
import com.nodelike.sikemux.core.ServerId
import com.nodelike.sikemux.core.resolveAndroidDeviceName
import com.nodelike.sikemux.core.resolveAndroidInstallationId
import com.nodelike.sikemux.design.ToastState
import com.nodelike.sikemux.design.isPale
import com.nodelike.sikemux.dictate.WideMicWidget
import com.nodelike.sikemux.lock.LockStore
import com.nodelike.sikemux.notify.AnswerFailures
import com.nodelike.sikemux.notify.NotifyHooks
import com.nodelike.sikemux.notify.NotifyPrefsStore
import com.nodelike.sikemux.notify.NotifySwitch
import com.nodelike.sikemux.notify.PushTokens
import com.nodelike.sikemux.settings.AccountActions
import com.nodelike.sikemux.settings.CrashReports
import com.nodelike.sikemux.settings.HapticsPref
import com.nodelike.sikemux.stash.StashApi
import com.nodelike.sikemux.stash.StashStore
import com.nodelike.sikemux.updates.PrefsDismissedUpdateStore
import com.nodelike.sikemux.updates.UpdateController
import com.nodelike.sikemux.updates.createUpdateBackend
import com.nodelike.sikemux.voice.DictationPlumbing
import com.nodelike.sikemux.voice.VoiceStore
import com.nodelike.sikemux.widgets.LimitsWidgetStore
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import uniffi.sikemux_mobile.ConnectionInterface
import java.io.File
import java.lang.ref.WeakReference
import java.util.concurrent.ConcurrentHashMap

@Stable
internal class AppContainer(
    private val context: Context,
) {
    val appScope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)

    val httpClient = accountHttpClient()
    val vault = AndroidSecureKeyStore(context)
    val secrets = KeystoreSecretStore(context)
    val hapticsPref = HapticsPref(context)
    val crashReports = CrashReports(context)

    val pairedStore = PairedStore(File(context.filesDir, "paired.json"))
    val keptView = KeptView(File(context.cacheDir, "kept"), appScope)
    val networkMonitor = NetworkMonitor(context)

    val notifyPrefs = NotifyPrefsStore(context)
    val notifyHooks = NotifyHooks(context, notifyPrefs, appScope)
    val answerFailures = AnswerFailures(context)

    val serverAttachments = ServerAttachments(context, httpClient, notifyPrefs, appScope)
    private var onServerSignOutCleanup: (suspend (ServerId) -> Unit)? = null

    val serverRegistry =
        ServerRegistry(
            storageDir = context.filesDir,
            vault = vault,
            secrets = secrets,
            httpClient = httpClient,
            scope = appScope,
            defaultDeviceName = { resolveAndroidDeviceName(context) },
            installationIdProvider = { resolveAndroidInstallationId(context) },
            signerFactory = { store -> CoreDeviceSigner(store) },
            cleanupForServer = { serverId ->
                object : SignedOutCleanup {
                    override suspend fun forgetAccountData() {
                        onServerSignOutCleanup?.invoke(serverId)
                    }

                    override suspend fun forgetServerData() = forgetServer(serverId)
                }
            },
            onPlaneAdded = serverAttachments::attach,
            onPlaneRemoved = { serverId ->
                serverAttachments.detach(serverId)
                forgetHostsForServer(serverId)
            },
        )

    var servers: Servers by mutableStateOf(LiveServers(serverRegistry, serverAttachments))
        private set
    val toast = ToastState()

    val relayDirectory: RelayDirectory get() = serverRegistry.cloudPlane.relayDirectory
    val identityStore: DeviceIdentityStore get() = serverRegistry.cloudPlane.identityStore
    val accountStore: AccountStore get() = serverRegistry.cloudPlane.accountStore
    val providerSignIn: ProviderSignIn get() = serverRegistry.cloudPlane.providerSignIn
    val pushTokens: PushTokens get() = serverAttachments.requirePushTokens(ServerId.CLOUD)
    val stashApi: StashApi get() = serverAttachments.stashApiFor(serverRegistry.activePlane.serverId)

    fun stashApiForHost(hostKey: String?): StashApi {
        val owner = hostKey?.let(hub::device)?.owningServerId?.takeIf { it in serverRegistry.signedInAccountsByServer }
        return owner?.let(serverAttachments::stashApiFor) ?: stashApi
    }

    private val latestViews = ConcurrentHashMap<String, DeviceView>()
    private var limitsRefresher: (() -> Unit)? = null
    private var limitsForgetter: ((String) -> Unit)? = null
    private var chatDetailSyncer: ((ConnectionInterface) -> Unit)? = null
    private val hubHooks =
        object : HubHooks {
            override fun onHostOpened(
                core: String,
                connection: ConnectionInterface,
            ) {
                notifyHooks.onHostOpened(core, connection)
                limitsRefresher?.invoke()
                chatDetailSyncer?.invoke(connection)
            }

            override fun onViewReceived(
                core: String,
                view: DeviceView,
                fresh: Boolean,
            ) {
                notifyHooks.onViewReceived(core, view, fresh)
                latestViews[core] = view
                AppShortcuts.publish(context, latestViews)
                limitsRefresher?.invoke()
            }

            override fun onHostForgotten(core: String) {
                notifyHooks.onHostForgotten(core)
                latestViews.remove(core)
                AppShortcuts.publish(context, latestViews)
                limitsForgetter?.invoke(core)
            }

            override fun onDevicesReloaded(devices: List<PairedDevice>) = notifyHooks.onDevicesReloaded(devices)
        }

    val hub =
        Hub(
            identityStore = identityStore,
            pairedStore = pairedStore,
            keptView = keptView,
            relayDirectory = relayDirectory,
            scope = appScope,
            networkMonitor = networkMonitor,
            hooks = hubHooks,
            deviceResolver = serverRegistry,
        )

    val hostForeground = HostForeground(hub, serverRegistry) { _showcaseMode.value }
    val hostFiles = HostFiles(File(context.cacheDir, "host-files"), hub, appScope)
    val orgLogos = OrgLogos(hub, appScope, Bitmap::isPale)
    val artifactChunkCache = ArtifactChunkCache(File(context.cacheDir, "artifact-chunks"))
    val artifactStore = ArtifactStore(HubArtifactSource(hub), keptView, appScope, artifactChunkCache)
    val callStore =
        CallStore(
            hub = hub,
            scope = appScope,
            answerFailures = answerFailures.failures,
            clearAnswerFailure = answerFailures::clear,
        )

    val draftStore = DraftStore(File(context.filesDir, "drafts"))
    val outboxStore = OutboxStore(File(context.filesDir, "outbox"))
    val lockStore = LockStore(vault = vault)

    @Volatile
    private var foregroundActivityRef = WeakReference<Activity>(null)
    private var updatesStarted = false
    private var updateControllerRef: UpdateController? = null
    private val updateBackend =
        createUpdateBackend(
            context = context,
            httpClient = httpClient,
            onState = { next -> updateControllerRef?.onBackendStateChanged(next) },
            onInstallEvent = { event ->
                updateControllerRef?.onInstallEvent(event) { confirm ->
                    val activity = foregroundActivityRef.get() ?: return@onInstallEvent false
                    runCatching { activity.startActivity(confirm) }.isSuccess
                } ?: false
            },
        )
    val updateController =
        UpdateController(
            backend = updateBackend,
            relayDirectory = relayDirectory,
            scope = appScope,
            dismissStore = PrefsDismissedUpdateStore(context),
        ).also { updateControllerRef = it }

    val limitsStore = LimitsStore(hub, appScope)
    val limitsWidgetStore = LimitsWidgetStore(context)
    val chatDetailStore = ChatDetailStore(context, hub, appScope)
    val voiceStore = VoiceStore(context, hub, appScope)
    val dictation = DictationPlumbing(context, hub, voiceStore)

    val notifySwitch = NotifySwitch(context, hub, notifyHooks, notifyPrefs, serverAttachments::syncAllPushTokens)

    val stashStore =
        StashStore(
            server = ActiveStash { stashApi },
            file = File(context.filesDir, "stash/kept.json"),
            downloads = File(context.cacheDir, "stash"),
            scope = appScope,
        )

    val hostJoins =
        HostJoins(
            heldFile = File(context.filesDir, "held-hosts.json"),
            identityStore = identityStore,
            hub = hub,
            fetchTicketJson = { hostCore -> fetchServerJoinTicket(serverRegistry, ServerId.CLOUD, hostCore) },
            scope = appScope,
            identityStoreFor = serverRegistry::identityStoreFor,
            fetchTicketFor = { serverId, hostCore -> fetchServerJoinTicket(serverRegistry, serverId, hostCore) },
        )

    val accountActions = AccountActions(accountStore, identityStore, pushTokens)
    val router = Router(selectHost = hub::selectHost, onServerInvite = serverRegistry::onInviteUri)

    private val _showcaseMode = MutableStateFlow(false)
    val showcaseMode: StateFlow<Boolean> = _showcaseMode.asStateFlow()

    private var lastSignedInAccounts: Map<ServerId, String> = emptyMap()

    init {
        limitsStore.onUsagesChanged = { byHost, nowMs -> limitsWidgetStore.sync(byHost, nowMs) }
        limitsRefresher = { appScope.launch(Dispatchers.IO) { limitsStore.refreshIfDue() } }
        limitsForgetter = { core -> limitsStore.forgetHost(core) }
        chatDetailSyncer = { conn ->
            chatDetailStore.syncFrom(conn)
            voiceStore.syncFrom(conn)
        }
        onServerSignOutCleanup = ::performSignedOutCleanup
    }

    fun start() {
        notifySwitch.adoptSystemPermissionIfUnset()
        identityStore.warmUpNativeCore()
        hub.startObservingPlatform()
        appScope.followActiveStash(serverRegistry, stashStore, showing = { !_showcaseMode.value })
        observeAccountLifecycle()
        observeNetworkAndLock()
        appScope.launch {
            serverRegistry.planes.forEach { runCatching { (it.deviceSigner as? CoreDeviceSigner)?.prime() } }
            serverRegistry.loadAll()
            hub.reloadDevices()
            notifySwitch.syncWithSystem()
        }
    }

    fun syncNotifications() {
        appScope.launch { notifySwitch.syncWithSystem() }
    }

    fun startUpdatesIfNeeded() {
        if (updatesStarted || _showcaseMode.value) return
        updatesStarted = true
        updateController.onColdStart()
    }

    fun setForegroundActivity(activity: Activity) {
        foregroundActivityRef = WeakReference(activity)
    }

    fun clearForegroundActivity(activity: Activity) {
        if (foregroundActivityRef.get() === activity) foregroundActivityRef = WeakReference(null)
    }

    fun enterShowcase(launch: ShowcaseLaunch) {
        if (!BuildConfig.DEBUG && !BuildConfig.IS_DEV) return
        _showcaseMode.value = true
        servers = launch.servers
        updateController.disableForShowcase()
        lockStore.bypassForShowcase()
        router.setLocked(false)
        appScope.launch {
            hub.enterShowcase(launch.world)
            launch.homeHost?.let { hub.selectHost(ActiveHostSelection.Single(it)) }
            router.resetToHome(launch.initialTab)
            if (launch.initialRoute != Route.Home) router.push(launch.initialRoute)
            if (launch.openSettings) router.openAccountSheet()
            launch.openUrl?.let { router.openUri(it) }
            launch.draft?.let { router.handoffDictationDraft(it.core, it.agentId, it.text, it.project) }
        }
    }

    fun agentNameFor(agentId: String): String = agentNameIn(latestViews.values, agentId)

    private fun observeAccountLifecycle() {
        appScope.launch {
            serverRegistry.phoneRegistered.collect { (serverId, createdAtMs) ->
                if (!_showcaseMode.value) serverAttachments.pushTokensFor(serverId)?.phoneAdded(createdAtMs)
            }
        }
        appScope.launch {
            serverRegistry.servers.collect {
                if (_showcaseMode.value) return@collect
                val accounts = serverRegistry.signedInAccountsByServer
                lockStore.followSignedIn(accounts.isNotEmpty())
                crashReports.account(accounts[ServerId.CLOUD] ?: accounts.values.firstOrNull())
                if (accounts != lastSignedInAccounts) {
                    lastSignedInAccounts = accounts
                    hostJoins.followAccounts(accounts)
                    if (accounts.isNotEmpty()) serverAttachments.syncAllPushTokens()
                }
                val descriptors = registeredHostDescriptors(serverRegistry)
                if (descriptors.isNotEmpty()) hostJoins.joinNew(descriptors)
            }
        }
    }

    private fun observeNetworkAndLock() {
        appScope.launch {
            networkMonitor.changes.collect {
                if (it.kind != NetworkChangeKind.Lost) serverRegistry.networkBackAll()
            }
        }
        appScope.launch {
            lockStore.state.collect { router.setLocked(!it.isOpen && !_showcaseMode.value) }
        }
        appScope.launch {
            relayDirectory.updateRequired.collect { if (it != null) identityStore.goOffline() }
        }
    }

    private suspend fun forgetServer(serverId: ServerId) {
        serverAttachments.pushTokensFor(serverId)?.forget()
        forgetHostsForServer(serverId)
    }

    private suspend fun forgetHostsForServer(serverId: ServerId) {
        hostJoins.forgetServer(serverId)
        hub.paired.value.devices
            .filter { it.owningServerId == serverId }
            .forEach { hub.forget(it.core) }
    }

    private suspend fun performSignedOutCleanup(serverId: ServerId) {
        forgetServer(serverId)
        val remaining = serverRegistry.signedInAccountsByServer - serverId
        if (remaining.isEmpty()) {
            stashStore.forget()
            pushTokens.forget()
            answerFailures.clearAll()
            hostFiles.trimMemory()
            limitsStore.forget()
            limitsWidgetStore.forget()
            dictation.clearOnSignOut()
            WideMicWidget.redraw(context)
            crashReports.account(null)
            crashReports.forget()
            lockStore.setEnabled(false)
            lockStore.clearPasscode()
            hostJoins.followAccounts(emptyMap())
            latestViews.clear()
            AppShortcuts.clear(context)
            router.resetToHome()
        }
    }
}
