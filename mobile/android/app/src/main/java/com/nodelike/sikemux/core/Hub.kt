package com.nodelike.sikemux.core

import androidx.compose.runtime.Stable
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import uniffi.sikemux_mobile.ConnectionInterface
import uniffi.sikemux_mobile.CoreListener
import uniffi.sikemux_mobile.MobileException
import java.io.Closeable
import java.util.UUID

@Stable
class Hub(
    private val identityStore: DeviceIdentityStore,
    private val pairedStore: PairedStore,
    private val keptView: KeptView,
    relayDirectory: RelayDirectory,
    private val scope: CoroutineScope,
    networkMonitor: NetworkMonitor? = null,
    private val showcase: ShowcaseWorld? = null,
    private val hooks: HubHooks = HubHooks.NoOp,
    private val mainDispatcher: CoroutineDispatcher = Dispatchers.Main.immediate,
    private val defaultDispatcher: CoroutineDispatcher = Dispatchers.Default,
    private val clockMs: () -> Long = System::currentTimeMillis,
    private val deviceResolver: ServerDeviceResolver = SingleServerDeviceResolver(identityStore, relayDirectory),
) : Closeable {
    private val _paired = MutableStateFlow(PairedHostsState())
    val paired: StateFlow<PairedHostsState> = _paired.asStateFlow()

    private val _selection = MutableStateFlow<ActiveHostSelection>(ActiveHostSelection.All)
    val selection: StateFlow<ActiveHostSelection> = _selection.asStateFlow()

    private val _snapshots = MutableStateFlow<Map<String, HostSnapshot>>(emptyMap())
    val snapshots: StateFlow<Map<String, HostSnapshot>> = _snapshots.asStateFlow()

    private val _phoneOffline = MutableStateFlow(false)
    val phoneOffline: StateFlow<Boolean> = _phoneOffline.asStateFlow()

    private val hosts = LinkedHashMap<String, HostLive>()
    private val forgotten = HashSet<String>()
    private var nextOverlayId: Long = 0L

    @Volatile
    private var showcaseWorld: ShowcaseWorld? = showcase

    private val platformBridge =
        HubPlatformBridge(
            deviceResolver = deviceResolver,
            keptView = keptView,
            networkMonitor = networkMonitor,
            scope = scope,
            mainDispatcher = mainDispatcher,
            defaultDispatcher = defaultDispatcher,
            clockMs = clockMs,
            hostsProvider = { hosts.values },
            canRefreshEndpoint = { canRefreshEndpoint(hosts.values) },
            onPhoneOfflineChanged = { offline ->
                _phoneOffline.value = if (showcaseWorld != null) false else offline
            },
        )

    private val coordinator =
        object : HostCoordinator {
            override val isAwayOrBackgrounded: Boolean
                get() = platformBridge.away || platformBridge.backgrounded

            override fun isForgotten(core: String): Boolean = forgotten.contains(core)

            override fun canRefreshEndpoint(excluding: Set<String>): Boolean =
                canRefreshEndpoint(hosts.values, excluding)

            override fun refreshEndpoint() {
                deviceResolver.allIdentityStores().forEach { it.refreshDevice() }
            }

            override suspend fun dial(
                core: String,
                listener: CoreListener,
            ): ConnectionInterface {
                val activeShowcase = showcaseWorld
                return if (activeShowcase != null) {
                    if (core in activeShowcase.offline) throw MobileException.Connection("This host can't be reached.")
                    ShowcaseConnection(activeShowcase, core, listener, scope, defaultDispatcher)
                } else {
                    val serverId = device(core)?.owningServerId ?: ServerId.CLOUD
                    deviceResolver.identityStoreFor(serverId).device().connect(core = core, listener = listener)
                }
            }

            override fun onSnapshotChanged(
                core: String,
                snapshot: HostSnapshot,
            ) = publishSnapshots()

            override fun onHostOpened(
                core: String,
                connection: ConnectionInterface,
            ) = hooks.onHostOpened(core, connection)

            override fun onHostInfoUpdated(
                core: String,
                info: HostInfo,
            ) = syncHostInfo(core, info)

            override fun onHostLastSeen(
                core: String,
                seenMs: Long,
            ) {
                scope.launch(mainDispatcher) { update(core) { it.copy(lastSeen = seenMs) } }
            }

            override fun onViewReceived(
                core: String,
                view: DeviceView,
                rawJson: String?,
                rawChanged: Boolean,
                fresh: Boolean,
            ) {
                val viewKind = view.hostKind?.takeIf { it != HostKind.UNKNOWN }
                if (viewKind != null && device(core)?.hostKind != viewKind) {
                    scope.launch(mainDispatcher) { update(core) { it.copy(hostKind = viewKind) } }
                }
                if (rawChanged || fresh) keptView.saveView(core, view, rawJson)
                hooks.onViewReceived(core, view, fresh)
            }

            override fun onHostUnpaired(core: String) {
                scope.launch { keptView.forgetHost(core) }
                hooks.onHostForgotten(core)
            }
        }

    fun startObservingPlatform() = platformBridge.start()

    fun selectHost(selection: ActiveHostSelection) {
        _selection.value = selection
    }

    suspend fun reloadDevices() {
        val activeShowcase = showcaseWorld
        val devices = activeShowcase?.paired ?: pairedStore.all()
        val damaged = activeShowcase == null && pairedStore.damaged
        withContext(mainDispatcher) {
            _paired.value = PairedHostsState(devices, loaded = true, problem = if (damaged) DAMAGED_PROBLEM else null)
            _selection.value = resolveSelection(_selection.value, devices)
            hooks.onDevicesReloaded(devices)
        }
    }

    suspend fun enterShowcase(world: ShowcaseWorld) {
        withContext(mainDispatcher) {
            showcaseWorld = world
            _phoneOffline.value = false
            forgotten.clear()
            hosts.values.forEach { it.close() }
            hosts.clear()
            publishSnapshots()
        }
        reloadDevices()
    }

    suspend fun readDevicesAgain() {
        pairedStore.readAgain()
        reloadDevices()
    }

    fun device(core: String): PairedDevice? = _paired.value.devices.firstOrNull { it.core == core }

    suspend fun remember(device: PairedDevice) {
        pairedStore.remember(device)
        reloadDevices()
    }

    suspend fun update(
        core: String,
        edit: (PairedDevice) -> PairedDevice,
    ) {
        withContext(mainDispatcher) {
            _paired.value =
                _paired.value.copy(devices = _paired.value.devices.map { if (it.core == core) edit(it) else it })
        }
        pairedStore.update(core, edit)
        reloadDevices()
    }

    fun updateOptimistic(
        core: String,
        edit: (PairedDevice) -> PairedDevice,
    ) {
        scope.launch(mainDispatcher) {
            _paired.value =
                _paired.value.copy(devices = _paired.value.devices.map { if (it.core == core) edit(it) else it })
            pairedStore.update(core, edit)
            reloadDevices()
        }
    }

    fun applyOverlay(
        core: String,
        transform: (DeviceView) -> DeviceView,
    ): HostOverlayHandle = live(core).addOverlay(++nextOverlayId, transform)

    fun live(core: String): HostLive {
        hosts[core]?.let { return it }
        if (forgotten.contains(core)) {
            return HostLive(
                core = core,
                scope = scope,
                coordinator = null,
                initialPhase = HostPhase.Offline("Forgotten."),
                initialQuiet = false,
            )
        }
        val created = HostLive(core, scope, coordinator, mainDispatcher, defaultDispatcher, clockMs)
        hosts[core] = created
        publishSnapshots()
        scope.launch(mainDispatcher) {
            val cached = showcaseWorld?.lastViewOf(core, defaultDispatcher) ?: keptView.loadView(core)
            if (cached != null && !forgotten.contains(core) && hosts[core] === created) {
                created.hydrateCachedView(cached)
            }
        }
        return created
    }

    fun openConnections(): List<Pair<String, ConnectionInterface>> =
        hosts.entries.mapNotNull { (core, host) -> host.connection?.let { core to it } }

    fun watch(core: String): HostWatch {
        val found = live(core)
        found.watchers += 1
        found.lingerJob?.cancel()
        found.lingerJob = null
        if (!found.isOpen && !found.settled) {
            if (found.tryingSinceMs == null) found.tryingSinceMs = clockMs()
            found.open()
        }
        return HostWatch { scope.launch(mainDispatcher) { unwatch(found) } }
    }

    fun retry(core: String) {
        val found = live(core)
        found.retryJob?.cancel()
        found.attempt = 0
        found.tryingSinceMs = clockMs()
        val store = deviceResolver.identityStoreFor(device(core)?.owningServerId ?: ServerId.CLOUD)
        if (canRefreshEndpoint(hosts.values, setOf(core))) store.refreshDevice() else store.notifyNetworkChange()
        found.open(again = true)
    }

    fun rejoined(core: String) {
        forgotten.remove(core)
        val found = live(core)
        if (found.isOpen) return
        found.attempt = 0
        found.tryingSinceMs = clockMs()
        if (found.watchers > 0) found.open() else found.setPhase(HostPhase.Connecting())
    }

    suspend fun forget(
        core: String,
        beforeUnpair: (suspend (ConnectionInterface) -> Unit)? = null,
    ) {
        val existing =
            withContext(mainDispatcher) {
                forgotten.add(core)
                hosts[core]
            }
        existing?.connection?.let { conn ->
            withTimeoutOrNull(UNPAIR_WAIT_MS) {
                beforeUnpair?.invoke(conn)
                runCatching { conn.unpair() }
            }
        }
        withContext(mainDispatcher) {
            if (existing != null) {
                existing.release()
                existing.setPhase(HostPhase.Offline("Forgotten."))
            }
            hosts.remove(core)
            publishSnapshots()
            hooks.onHostForgotten(core)
        }
        keptView.forgetHost(core)
        pairedStore.forget(core)
        reloadDevices()
    }

    fun onChatEvents(
        core: String,
        listener: (List<ChatDelivery>) -> Unit,
    ): HostWatch {
        val found = live(core)
        val id = UUID.randomUUID()
        found.chatListeners[id] = listener
        return HostWatch { scope.launch(mainDispatcher) { found.chatListeners.remove(id) } }
    }

    fun onAppBackground() = platformBridge.onAppBackground()

    fun onAppForeground() = platformBridge.onAppForeground()

    fun onNetworkChanged() = platformBridge.onNetworkChanged()

    override fun close() {
        platformBridge.close()
        hosts.values.forEach { it.close() }
        hosts.clear()
        publishSnapshots()
    }

    private fun syncHostInfo(
        core: String,
        info: HostInfo,
    ) {
        val known = device(core) ?: return
        val access = info.access ?: known.access
        val hostKind = info.kind?.takeIf { it != HostKind.UNKNOWN } ?: known.hostKind
        val changed =
            known.model != info.model ||
                known.channel != info.channel ||
                known.version != info.version ||
                known.access != access ||
                known.hostKind != hostKind
        if (!changed) return
        scope.launch(mainDispatcher) {
            update(core) {
                it.copy(
                    access = access,
                    model = info.model,
                    channel = info.channel,
                    version = info.version,
                    hostKind = hostKind,
                )
            }
        }
    }

    private fun unwatch(found: HostLive) {
        if (found.watchers <= 0) return
        found.watchers -= 1
        if (found.watchers > 0 || hosts[found.core] !== found) return
        found.lingerJob?.cancel()
        found.lingerJob =
            scope.launch(mainDispatcher) {
                delay(LINGER_MS)
                if (found.watchers == 0 && hosts[found.core] === found) found.closeHost("Not in use.")
            }
    }

    private fun publishSnapshots() {
        _snapshots.value = hosts.mapValues { (_, host) -> host.currentSnapshot }
    }

    companion object {
        private const val LINGER_MS = 30_000L
        private const val UNPAIR_WAIT_MS = 3_000L
        private const val DAMAGED_PROBLEM =
            "The list of paired hosts couldn't be read, so it was started again. Connect your hosts again."
    }
}

private fun canRefreshEndpoint(
    hosts: Collection<HostLive>,
    excluding: Set<String> = emptySet(),
): Boolean = hosts.none { it.core !in excluding && (it.isOpen || it.probing) }

private fun resolveSelection(
    current: ActiveHostSelection,
    devices: List<PairedDevice>,
): ActiveHostSelection =
    when {
        current is ActiveHostSelection.Single && devices.none { it.core == current.core } ->
            if (devices.size == 1) ActiveHostSelection.Single(devices[0].core) else ActiveHostSelection.All
        current is ActiveHostSelection.All && devices.size == 1 -> ActiveHostSelection.Single(devices[0].core)
        else -> current
    }
