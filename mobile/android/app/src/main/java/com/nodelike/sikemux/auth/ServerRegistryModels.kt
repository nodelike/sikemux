package com.nodelike.sikemux.auth

import androidx.compose.runtime.Immutable
import androidx.compose.runtime.Stable
import com.nodelike.sikemux.core.AuthConfig
import com.nodelike.sikemux.core.AuthMode
import com.nodelike.sikemux.core.ClerkAuthConfig
import com.nodelike.sikemux.core.DeviceIdentityStore
import com.nodelike.sikemux.core.KeyValueVault
import com.nodelike.sikemux.core.PushConfig
import com.nodelike.sikemux.core.PushMode
import com.nodelike.sikemux.core.RelayDirectory
import com.nodelike.sikemux.core.ServerId
import com.nodelike.sikemux.core.WireJson
import com.nodelike.sikemux.core.writeAtomicBytes
import kotlinx.coroutines.CoroutineScope
import kotlinx.serialization.Serializable
import kotlinx.serialization.SerializationException
import kotlinx.serialization.encodeToString
import okhttp3.OkHttpClient
import java.io.File

@Serializable
data class PersistedServerEntry(
    val id: String,
    val origin: String,
    val authConfig: AuthConfig,
)

@Serializable
data class PersistedServers(
    val version: Int = 1,
    val activeServerId: String = ServerId.CLOUD_VALUE,
    val servers: List<PersistedServerEntry> = emptyList(),
)

@Immutable
data class ServerSummary(
    val id: ServerId,
    val origin: String,
    val displayName: String,
    val iconUrl: String?,
    val authMode: AuthMode,
    val authConfig: AuthConfig,
    val accountState: AccountState,
    val registration: Registration?,
    val hostCount: Int,
    val isCloud: Boolean,
    val pushEnabled: Boolean,
)

@Immutable
data class ServerHostEntry(
    val serverId: ServerId,
    val serverName: String,
    val device: WireDevice,
)

@Stable
class ServerPlane(
    val serverId: ServerId,
    val origin: String,
    val authConfig: AuthConfig,
    val relayDirectory: RelayDirectory,
    val identityStore: DeviceIdentityStore,
    val deviceSigner: DeviceSigner,
    val accountStore: AccountStore,
    val providerSignIn: ProviderSignIn,
) {
    val displayName: String
        get() =
            authConfig.serverName?.takeIf { it.isNotBlank() }
                ?: if (serverId.isCloud) "Sikemux Cloud" else origin.removePrefix("https://").removePrefix("http://")

    val pushEnabled: Boolean
        get() = authConfig.effectivePush.enabled

    fun toSummary(state: AccountState = accountStore.state.value): ServerSummary {
        val signedIn = state as? AccountState.SignedIn
        return ServerSummary(
            id = serverId,
            origin = origin,
            displayName = displayName,
            iconUrl = authConfig.iconUrl,
            authMode = authConfig.effectiveAuthMode,
            authConfig = authConfig,
            accountState = state,
            registration = signedIn?.registration,
            hostCount = signedIn?.hosts?.hosts?.size ?: 0,
            isCloud = serverId.isCloud,
            pushEnabled = pushEnabled,
        )
    }
}

internal object ServerRegistryPersistence {
    fun read(file: File): PersistedServers {
        if (!file.exists()) return PersistedServers()
        return try {
            WireJson.decodeFromString(PersistedServers.serializer(), file.readText(Charsets.UTF_8))
        } catch (_: SerializationException) {
            PersistedServers()
        } catch (_: Exception) {
            PersistedServers()
        }
    }

    fun write(
        file: File,
        activeServerId: ServerId,
        planes: List<ServerPlane>,
    ) {
        val entries =
            planes.map { plane ->
                PersistedServerEntry(id = plane.serverId.value, origin = plane.origin, authConfig = plane.authConfig)
            }
        val payload = PersistedServers(activeServerId = activeServerId.value, servers = entries)
        runCatching {
            writeAtomicBytes(file, WireJson.encodeToString(payload).toByteArray(Charsets.UTF_8))
        }
    }

    fun ensureCloudPresent(
        entries: List<PersistedServerEntry>,
        cloudOrigin: String,
        cloudClerkKey: String,
    ): List<PersistedServerEntry> {
        val canonicalCloud = ServerId.canonicalOrigin(cloudOrigin) ?: cloudOrigin.trimEnd('/')
        if (entries.any { it.id == ServerId.CLOUD_VALUE }) return entries
        val cloudEntry =
            PersistedServerEntry(
                id = ServerId.CLOUD_VALUE,
                origin = canonicalCloud,
                authConfig =
                    AuthConfig(
                        authMode = AuthMode.Clerk,
                        serverName = "Sikemux Cloud",
                        apiOrigin = canonicalCloud,
                        clerk = ClerkAuthConfig(publishableKey = cloudClerkKey),
                        push = PushConfig(mode = PushMode.Cloud),
                    ),
            )
        return listOf(cloudEntry) + entries
    }
}

@Suppress("LongParameterList")
internal fun buildServerPlane(
    serverId: ServerId,
    origin: String,
    authConfig: AuthConfig,
    storageDir: File,
    vault: KeyValueVault,
    secrets: SecretStore,
    httpClient: OkHttpClient,
    scope: CoroutineScope,
    defaultDeviceName: () -> String,
    installationIdProvider: () -> String?,
    signerFactory: (DeviceIdentityStore) -> DeviceSigner,
    cleanupForServer: (ServerId) -> SignedOutCleanup,
    cloudOrigin: String,
    cloudClerkKey: String,
    urlScheme: String,
    appVersion: String,
    now: () -> Long,
    oidcClientFactory: ((AccountConfig, SecretStore, OkHttpClient, () -> Long) -> OidcSessionClient)?,
): ServerPlane {
    val relayFile =
        if (serverId.isCloud) {
            File(storageDir, "relays.json")
        } else {
            File(storageDir, "relays-${serverId.value}.json")
        }
    val relayDirectory =
        RelayDirectory(
            storageFile = relayFile,
            scope = scope,
            httpClient = httpClient,
            apiBaseUrl = { origin },
            serverId = serverId,
            allowCloudFallback = serverId.isCloud,
            initialSeedRelays = authConfig.network?.relays.orEmpty(),
        )
    val identityStore =
        DeviceIdentityStore(
            vault = vault,
            relayDirectory = relayDirectory,
            scope = scope,
            defaultDeviceName = defaultDeviceName,
            installationIdProvider = installationIdProvider,
            serverId = serverId,
        )
    val signer = signerFactory(identityStore)
    val config =
        if (serverId.isCloud) {
            AccountConfig(
                clerkPublishableKey = authConfig.clerk?.publishableKey?.takeIf { it.isNotBlank() } ?: cloudClerkKey,
                apiUrl = origin,
                scheme = urlScheme,
                googleClientId = AccountConfig.forBuild().googleClientId,
                appVersion = appVersion,
                serverId = ServerId.CLOUD,
                authMode = authConfig.effectiveAuthMode,
                oidc = authConfig.oidc,
                push = authConfig.effectivePush,
                serverName = authConfig.serverName ?: "Sikemux Cloud",
            )
        } else {
            AccountConfig.forServer(
                origin = origin,
                authConfig = authConfig,
                scheme = urlScheme,
                appVersion = appVersion,
                defaultCloudOrigin = cloudOrigin,
            )
        }
    val accountStore =
        AccountStore(
            config = config,
            secrets = secrets,
            signer = signer,
            cleanup = cleanupForServer(serverId),
            scope = scope,
            http = httpClient,
            now = now,
            oidcClientFactory = oidcClientFactory,
        )
    return ServerPlane(
        serverId = serverId,
        origin = origin,
        authConfig = authConfig,
        relayDirectory = relayDirectory,
        identityStore = identityStore,
        deviceSigner = signer,
        accountStore = accountStore,
        providerSignIn = ProviderSignIn(accountStore),
    )
}
