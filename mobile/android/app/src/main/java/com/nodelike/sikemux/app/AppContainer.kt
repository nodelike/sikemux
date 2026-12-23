package com.nodelike.sikemux.app

import android.app.Activity
import android.content.Context
import androidx.compose.runtime.Stable
import com.nodelike.sikemux.BuildConfig
import com.nodelike.sikemux.artifacts.ArtifactChunkCache
import com.nodelike.sikemux.artifacts.ArtifactStore
import com.nodelike.sikemux.artifacts.HubArtifactSource
import com.nodelike.sikemux.asks.CallStore
import com.nodelike.sikemux.auth.AccountConfig
import com.nodelike.sikemux.auth.AccountState
import com.nodelike.sikemux.auth.AccountStore
import com.nodelike.sikemux.auth.JoinTicket
import com.nodelike.sikemux.auth.KeystoreSecretStore
import com.nodelike.sikemux.auth.ProviderSignIn
import com.nodelike.sikemux.auth.Registration
import com.nodelike.sikemux.auth.SignedOutCleanup
import com.nodelike.sikemux.auth.accountHttpClient
import com.nodelike.sikemux.auth.accountJson
import com.nodelike.sikemux.chat.composer.DraftStore
import com.nodelike.sikemux.chat.composer.OutboxStore
import com.nodelike.sikemux.core.AccountHostDescriptor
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
import com.nodelike.sikemux.core.resolveAndroidDeviceName
import com.nodelike.sikemux.core.resolveAndroidInstallationId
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

    val relayDirectory =
        RelayDirectory(
            storageFile = File(context.filesDir, "relays.json"),
            scope = appScope,
            httpClient = httpClient,
        )

    val identityStore =
        DeviceIdentityStore(
            vault = vault,
            relayDirectory = relayDirectory,
            scope = appScope,
            defaultDeviceName = { resolveAndroidDeviceName(context) },
            installationIdProvider = { resolveAndroidInstallationId(context) },
        )

    private val deviceSigner = CoreDeviceSigner(identityStore)
    val pairedStore = PairedStore(File(context.filesDir, "paired.json"))
    val keptView = KeptView(File(context.cacheDir, "kept"), appScope)
    val networkMonitor = NetworkMonitor(context)

    val notifyPrefs = NotifyPrefsStore(context)
    val notifyHooks = NotifyHooks(context, notifyPrefs, appScope)
    val answerFailures = AnswerFailures(context)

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
        )

    val hostFiles = HostFiles(File(context.cacheDir, "host-files"), hub, appScope)
    val orgLogos = OrgLogos(hub, appScope)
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

    val limitsStore = LimitsStore(hub)
    val limitsWidgetStore = LimitsWidgetStore(context)
    val chatDetailStore = ChatDetailStore(context, hub, appScope)
    val voiceStore = VoiceStore(context, hub, appScope)

    private var onSignOutCleanup: (suspend () -> Unit)? = null
    private val signedOutCleanup =
        object : SignedOutCleanup {
            override suspend fun forgetAccountData() {
                onSignOutCleanup?.invoke()
            }
        }

    val accountStore =
        AccountStore(
            config = AccountConfig.forBuild(),
            secrets = secrets,
            signer = deviceSigner,
            cleanup = signedOutCleanup,
            scope = appScope,
            http = httpClient,
        )

    val providerSignIn = ProviderSignIn(accountStore)
    val pushTokens = PushTokens(context, accountStore.api, identityStore, notifyPrefs, appScope)
    val notifySwitch = NotifySwitch(context, hub, notifyHooks, notifyPrefs, pushTokens)

    val stashApi =
        StashApi(
            api = accountStore.api,
            apiUrl = accountStore.config.apiUrl,
            http = httpClient,
            token = accountStore.tokenProvider,
        )
    val stashStore =
        StashStore(
            server = stashApi,
            file = File(context.filesDir, "stash/kept.json"),
            downloads = File(context.cacheDir, "stash"),
            scope = appScope,
        )

    val hostJoins =
        HostJoins(
            heldFile = File(context.filesDir, "held-hosts.json"),
            identityStore = identityStore,
            hub = hub,
            fetchTicketJson = { hostCore ->
                val phoneId = identityStore.deviceIdentity().id()
                val ticket = accountStore.api.join(phone = phoneId, host = hostCore)
                accountJson.encodeToString(JoinTicket.serializer(), ticket)
            },
            scope = appScope,
        )

    val accountActions = AccountActions(accountStore, identityStore, pushTokens)
    val router = Router(selectHost = hub::selectHost)

    private val _showcaseMode = MutableStateFlow(false)
    val showcaseMode: StateFlow<Boolean> = _showcaseMode.asStateFlow()

    private var lastSignedInUserId: String? = null

    init {
        limitsStore.onUsagesChanged = { byHost, nowMs -> limitsWidgetStore.sync(byHost, nowMs) }
        limitsRefresher = { appScope.launch(Dispatchers.IO) { limitsStore.refreshIfDue() } }
        limitsForgetter = { core -> limitsStore.forgetHost(core) }
        chatDetailSyncer = { conn ->
            chatDetailStore.syncFrom(conn)
            voiceStore.syncFrom(conn)
        }
        onSignOutCleanup = ::performSignedOutCleanup
    }

    fun start() {
        notifySwitch.adoptSystemPermissionIfUnset()
        identityStore.warmUpNativeCore()
        hub.startObservingPlatform()
        stashStore.follow(accountStore.stashChanges)
        observeAccountLifecycle()
        observeNetworkAndLock()
        appScope.launch {
            runCatching { deviceSigner.prime() }
            accountStore.load()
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
        if (foregroundActivityRef.get() === activity) {
            foregroundActivityRef = WeakReference(null)
        }
    }

    fun enterShowcase(launch: ShowcaseLaunch) {
        if (!BuildConfig.DEBUG && !BuildConfig.IS_DEV) return
        _showcaseMode.value = true
        updateController.disableForShowcase()
        lockStore.bypassForShowcase()
        router.setLocked(false)
        appScope.launch {
            hub.enterShowcase(launch.world)
            router.resetToHome(launch.initialTab)
            if (launch.initialRoute != Route.Home) {
                router.push(launch.initialRoute)
            }
            if (launch.openSettings) {
                router.openAccountSheet()
            }
            launch.openUrl?.let { router.openUri(it) }
        }
    }

    fun agentNameFor(agentId: String): String {
        latestViews.values.forEach { view ->
            view.inbox.agents.firstOrNull { it.agentId == agentId }?.let { agent ->
                return agent.name?.let { "@$it" } ?: agent.title.ifBlank { agentId }
            }
            view.chats.firstOrNull { it.agentId == agentId }?.let { chat ->
                return chat.name?.let { "@$it" } ?: chat.title?.ifBlank { agentId } ?: agentId
            }
        }
        return agentId
    }

    private fun observeAccountLifecycle() {
        appScope.launch {
            accountStore.phoneRegistered.collect { createdAtMs ->
                if (!_showcaseMode.value) pushTokens.phoneAdded(createdAtMs)
            }
        }
        appScope.launch {
            accountStore.state.collect { state ->
                if (_showcaseMode.value) return@collect
                val signedIn = state as? AccountState.SignedIn
                val userId = signedIn?.profile?.userId
                lockStore.followSignedIn(signedIn != null)
                crashReports.account(userId)
                if (userId != lastSignedInUserId) {
                    lastSignedInUserId = userId
                    hostJoins.followAccount(userId)
                    if (signedIn != null) {
                        pushTokens.syncSoon()
                        appScope.launch { stashStore.refresh() }
                    }
                }
                if (signedIn != null && signedIn.registration == Registration.Registered && signedIn.hosts.loaded) {
                    val descriptors =
                        signedIn.hosts.hosts.map { AccountHostDescriptor(it.key, it.name ?: it.key.take(8)) }
                    hostJoins.joinNew(descriptors)
                }
            }
        }
    }

    private fun observeNetworkAndLock() {
        appScope.launch {
            networkMonitor.changes.collect { transition ->
                if (transition.kind != NetworkChangeKind.Lost) accountStore.networkBack()
            }
        }
        appScope.launch {
            lockStore.state.collect { lockState ->
                router.setLocked(!lockState.isOpen && !_showcaseMode.value)
            }
        }
        appScope.launch {
            relayDirectory.updateRequired.collect { req ->
                if (req != null) identityStore.goOffline()
            }
        }
    }

    private suspend fun performSignedOutCleanup() {
        pushTokens.forget()
        answerFailures.clearAll()
        stashStore.forget()
        hostFiles.trimMemory()
        limitsStore.forget()
        limitsWidgetStore.forget()
        crashReports.account(null)
        crashReports.forget()
        lockStore.setEnabled(false)
        lockStore.clearPasscode()
        hostJoins.followAccount(null)
        latestViews.clear()
        AppShortcuts.clear(context)
        hub.paired.value.devices.forEach { hub.forget(it.core) }
        router.resetToHome()
    }
}
