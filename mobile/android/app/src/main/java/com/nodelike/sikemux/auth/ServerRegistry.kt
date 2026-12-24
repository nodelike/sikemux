package com.nodelike.sikemux.auth

import android.app.Activity
import android.net.Uri
import androidx.compose.runtime.Stable
import com.nodelike.sikemux.core.AppConfig
import com.nodelike.sikemux.core.AuthConfig
import com.nodelike.sikemux.core.AuthConfigDiscovery
import com.nodelike.sikemux.core.DeviceIdentityStore
import com.nodelike.sikemux.core.DiscoveredServer
import com.nodelike.sikemux.core.KeyValueVault
import com.nodelike.sikemux.core.RelayDirectory
import com.nodelike.sikemux.core.ServerDeviceResolver
import com.nodelike.sikemux.core.ServerId
import com.nodelike.sikemux.core.ServerInvite
import com.nodelike.sikemux.core.ServerInviteUri
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asSharedFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import okhttp3.OkHttpClient
import java.io.File
import java.util.concurrent.ConcurrentHashMap

@Stable
class ServerRegistry(
    private val storageDir: File,
    private val vault: KeyValueVault,
    private val secrets: SecretStore,
    private val httpClient: OkHttpClient,
    private val scope: CoroutineScope,
    private val defaultDeviceName: () -> String,
    private val installationIdProvider: () -> String?,
    private val signerFactory: (DeviceIdentityStore) -> DeviceSigner,
    private val cleanupForServer: (ServerId) -> SignedOutCleanup = {
        object : SignedOutCleanup {
            override suspend fun forgetAccountData() = Unit
        }
    },
    private val onPlaneAdded: (ServerPlane) -> Unit = {},
    private val onPlaneRemoved: suspend (ServerId) -> Unit = {},
    private val cloudOrigin: String = AppConfig.apiUrl,
    private val cloudClerkKey: String = AppConfig.clerkPublishableKey,
    private val urlScheme: String = AppConfig.urlScheme,
    private val appVersion: String = AppConfig.versionName,
    private val now: () -> Long = System::currentTimeMillis,
    private val oidcClientFactory: (
        (AccountConfig, SecretStore, OkHttpClient, () -> Long) -> OidcSessionClient
    )? = null,
) : ServerDeviceResolver {
    private val registryFile = File(storageDir, "servers.json")
    private val discovery = AuthConfigDiscovery(httpClient, defaultCloudOrigin = cloudOrigin)
    private val planesMap = LinkedHashMap<ServerId, ServerPlane>()
    private val planeJobs = ConcurrentHashMap<ServerId, List<Job>>()

    private val _servers = MutableStateFlow<List<ServerSummary>>(emptyList())
    val servers: StateFlow<List<ServerSummary>> = _servers.asStateFlow()

    private val _activeServerId = MutableStateFlow(ServerId.CLOUD)
    val activeServerId: StateFlow<ServerId> = _activeServerId.asStateFlow()

    private val _allHosts = MutableStateFlow<List<ServerHostEntry>>(emptyList())
    val allHosts: StateFlow<List<ServerHostEntry>> = _allHosts.asStateFlow()

    private val _hasSignedInServer = MutableStateFlow(false)
    val hasSignedInServer: StateFlow<Boolean> = _hasSignedInServer.asStateFlow()

    private val _pendingInvite = MutableStateFlow<ServerInvite?>(null)
    val pendingInvite: StateFlow<ServerInvite?> = _pendingInvite.asStateFlow()

    private val _stashChanges = MutableSharedFlow<ServerId>(extraBufferCapacity = 4)
    val stashChanges: SharedFlow<ServerId> = _stashChanges.asSharedFlow()

    private val _newDevices = MutableSharedFlow<Pair<ServerId, WireDevice>>(extraBufferCapacity = 8)
    val newDevices: SharedFlow<Pair<ServerId, WireDevice>> = _newDevices.asSharedFlow()

    private val _phoneRegistered = MutableSharedFlow<Pair<ServerId, Long>>(extraBufferCapacity = 4)
    val phoneRegistered: SharedFlow<Pair<ServerId, Long>> = _phoneRegistered.asSharedFlow()

    val cloudPlane: ServerPlane
        get() = synchronized(planesMap) { planesMap.getValue(ServerId.CLOUD) }

    val activePlane: ServerPlane
        get() = synchronized(planesMap) { planesMap[_activeServerId.value] ?: planesMap.getValue(ServerId.CLOUD) }

    init {
        val persisted = ServerRegistryPersistence.read(registryFile)
        val entries = ServerRegistryPersistence.ensureCloudPresent(persisted.servers, cloudOrigin, cloudClerkKey)
        entries.forEach { entry ->
            val id = ServerId(entry.id)
            if (!planesMap.containsKey(id)) {
                val plane = newServerPlane(id, entry.origin, entry.authConfig)
                planesMap[plane.serverId] = plane
                onPlaneAdded(plane)
                planeJobs[plane.serverId] =
                    subscribePlane(plane, scope, _stashChanges, _newDevices, _phoneRegistered) {
                        publishRegistryState(planes, _servers, _allHosts, _hasSignedInServer)
                    }
            }
        }
        val active = ServerId(persisted.activeServerId)
        _activeServerId.value = if (planesMap.containsKey(active)) active else ServerId.CLOUD
        publishRegistryState(planes, _servers, _allHosts, _hasSignedInServer)
    }

    override fun identityStoreFor(serverId: ServerId): DeviceIdentityStore =
        synchronized(planesMap) {
            planesMap[serverId]?.identityStore ?: planesMap.getValue(ServerId.CLOUD).identityStore
        }

    override fun relayDirectoryFor(serverId: ServerId): RelayDirectory =
        synchronized(planesMap) {
            planesMap[serverId]?.relayDirectory ?: planesMap.getValue(ServerId.CLOUD).relayDirectory
        }

    override fun allIdentityStores(): Collection<DeviceIdentityStore> =
        synchronized(planesMap) { planesMap.values.map { it.identityStore } }

    override fun allRelayDirectories(): Collection<RelayDirectory> =
        synchronized(planesMap) { planesMap.values.map { it.relayDirectory } }

    fun plane(serverId: ServerId): ServerPlane? = synchronized(planesMap) { planesMap[serverId] }

    fun planeForOrigin(origin: String?): ServerPlane {
        val canonical = origin?.let(ServerId::canonicalOrigin) ?: return activePlane
        val id = ServerId.fromOrigin(canonical, cloudOrigin) ?: return activePlane
        return plane(id) ?: activePlane
    }

    val planes: List<ServerPlane>
        get() = synchronized(planesMap) { planesMap.values.toList() }

    fun parseServerInviteUri(raw: String): ServerInvite? = ServerInviteUri.parse(raw)

    fun onInviteUri(invite: ServerInvite) {
        _pendingInvite.value = invite
    }

    fun dismissPendingInvite() {
        _pendingInvite.value = null
    }

    suspend fun discoverServer(urlOrEmail: String): DiscoveredServer = discovery.discover(urlOrEmail)

    suspend fun addServer(
        origin: String,
        authConfig: AuthConfig? = null,
    ): ServerPlane {
        val resolved =
            if (authConfig != null) {
                val canonical = ServerId.canonicalOrigin(origin) ?: origin.trimEnd('/')
                val id = ServerId.fromOrigin(canonical, cloudOrigin) ?: ServerId.CLOUD
                DiscoveredServer(origin = canonical, serverId = id, config = authConfig)
            } else {
                discovery.fetchServerConfig(origin)
            }
        val existing = plane(resolved.serverId)
        if (existing != null) {
            existing.relayDirectory.seedFromAuthConfig(resolved.config.network)
            setActiveServer(resolved.serverId)
            return existing
        }
        val created = newServerPlane(resolved.serverId, resolved.origin, resolved.config)
        synchronized(planesMap) {
            planesMap[created.serverId] = created
            onPlaneAdded(created)
            planeJobs[created.serverId] =
                subscribePlane(created, scope, _stashChanges, _newDevices, _phoneRegistered) {
                    publishRegistryState(planes, _servers, _allHosts, _hasSignedInServer)
                }
        }
        created.accountStore.load()
        _activeServerId.value = created.serverId
        ServerRegistryPersistence.write(registryFile, _activeServerId.value, planes)
        publishRegistryState(planes, _servers, _allHosts, _hasSignedInServer)
        return created
    }

    suspend fun setServer(origin: String): ServerPlane = addServer(origin)

    fun setActiveServer(serverId: ServerId) {
        if (plane(serverId) == null) return
        _activeServerId.value = serverId
        ServerRegistryPersistence.write(registryFile, _activeServerId.value, planes)
    }

    suspend fun removeServer(serverId: ServerId): Boolean {
        if (serverId.isCloud) return false
        val removed = synchronized(planesMap) { planesMap.remove(serverId) } ?: return false
        planeJobs.remove(serverId)?.forEach { it.cancel() }
        removed.accountStore.signOutHere(confirmed = false)
        removed.relayDirectory.clearCache()
        removed.identityStore.clearServerIdentity()
        onPlaneRemoved(serverId)
        if (_activeServerId.value == serverId) _activeServerId.value = ServerId.CLOUD
        ServerRegistryPersistence.write(registryFile, _activeServerId.value, planes)
        publishRegistryState(planes, _servers, _allHosts, _hasSignedInServer)
        return true
    }

    suspend fun resetToCloud() {
        val customIds = synchronized(planesMap) { planesMap.keys.filter { !it.isCloud } }
        for (id in customIds) {
            removeServer(id)
        }
        _activeServerId.value = ServerId.CLOUD
        ServerRegistryPersistence.write(registryFile, _activeServerId.value, planes)
        publishRegistryState(planes, _servers, _allHosts, _hasSignedInServer)
    }

    suspend fun signInOidc(
        serverId: ServerId,
        activity: Activity,
        prompt: String? = null,
    ) {
        val target = plane(serverId) ?: throw AccountProblem(null, "unknown_server", "Server is not configured.")
        target.accountStore.signInWithOidc(activity, prompt)
    }

    fun handBackOidc(uri: Uri): Boolean = planes.any { plane -> plane.accountStore.oidcClient?.handBack(uri) == true }

    fun resumedOidc() {
        planes.forEach { plane -> plane.accountStore.oidcClient?.resumed() }
    }

    fun loadAll() {
        planes.forEach { it.accountStore.load() }
    }

    fun foregroundAll() {
        planes.forEach { it.accountStore.foreground() }
    }

    fun backgroundAll() {
        planes.forEach { it.accountStore.background() }
    }

    fun networkBackAll() {
        planes.forEach { it.accountStore.networkBack() }
    }

    fun retryAllHosts() {
        planes.forEach { it.accountStore.hosts.retry() }
    }

    val signedInAccountsByServer: Map<ServerId, String>
        get() =
            planes.mapNotNull { plane ->
                val signedIn = plane.accountStore.state.value as? AccountState.SignedIn ?: return@mapNotNull null
                plane.serverId to signedIn.profile.userId
            }.toMap()

    private fun newServerPlane(
        serverId: ServerId,
        origin: String,
        authConfig: AuthConfig,
    ): ServerPlane =
        buildServerPlane(
            serverId = serverId,
            origin = origin,
            authConfig = authConfig,
            storageDir = storageDir,
            vault = vault,
            secrets = secrets,
            httpClient = httpClient,
            scope = scope,
            defaultDeviceName = defaultDeviceName,
            installationIdProvider = installationIdProvider,
            signerFactory = signerFactory,
            cleanupForServer = cleanupForServer,
            cloudOrigin = cloudOrigin,
            cloudClerkKey = cloudClerkKey,
            urlScheme = urlScheme,
            appVersion = appVersion,
            now = now,
            oidcClientFactory = oidcClientFactory,
        )
}

private fun publishRegistryState(
    snapshot: List<ServerPlane>,
    servers: MutableStateFlow<List<ServerSummary>>,
    allHosts: MutableStateFlow<List<ServerHostEntry>>,
    hasSignedInServer: MutableStateFlow<Boolean>,
) {
    servers.value = snapshot.map { it.toSummary() }
    allHosts.value = collectServerHosts(snapshot)
    hasSignedInServer.value = snapshot.any { it.accountStore.state.value is AccountState.SignedIn }
}

private fun subscribePlane(
    plane: ServerPlane,
    scope: CoroutineScope,
    stashChanges: MutableSharedFlow<ServerId>,
    newDevices: MutableSharedFlow<Pair<ServerId, WireDevice>>,
    phoneRegistered: MutableSharedFlow<Pair<ServerId, Long>>,
    onStateChanged: () -> Unit,
): List<Job> =
    listOf(
        scope.launch { plane.accountStore.state.collect { onStateChanged() } },
        scope.launch { plane.accountStore.stashChanges.collect { stashChanges.tryEmit(plane.serverId) } },
        scope.launch { plane.accountStore.newDevices.collect { newDevices.tryEmit(plane.serverId to it) } },
        scope.launch { plane.accountStore.phoneRegistered.collect { phoneRegistered.tryEmit(plane.serverId to it) } },
    )

private fun collectServerHosts(snapshot: List<ServerPlane>): List<ServerHostEntry> =
    snapshot.flatMap { plane ->
        val signedIn = plane.accountStore.state.value as? AccountState.SignedIn ?: return@flatMap emptyList()
        signedIn.hosts.hosts.map { host ->
            ServerHostEntry(serverId = plane.serverId, serverName = plane.displayName, device = host)
        }
    }
