package com.nodelike.sikemux.core

import androidx.compose.runtime.Immutable
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import kotlinx.serialization.Serializable
import kotlinx.serialization.encodeToString
import okhttp3.OkHttpClient
import okhttp3.Request
import uniffi.sikemux_mobile.RelaySetting
import java.io.File
import java.util.concurrent.TimeUnit

@Immutable
@Serializable
data class Relay(
    val url: String,
    val region: String = "default",
    val quicPort: Int? = null,
)

@Immutable
@Serializable
data class ChannelVersions(
    val nightly: String = "0.0.0",
    val stable: String = "0.0.0",
)

@Immutable
@Serializable
data class MinimumVersions(
    val ios: ChannelVersions = ChannelVersions(),
    val android: ChannelVersions = ChannelVersions(),
    val macos: ChannelVersions = ChannelVersions(),
)

@Immutable
@Serializable
data class WireNetwork(
    val relays: List<Relay> = emptyList(),
    val minimumVersions: MinimumVersions = MinimumVersions(),
)

@Immutable
data class MinimumVersionRequirement(
    val current: String,
    val minimum: String,
)

class RelayDirectory(
    private val storageFile: File,
    private val scope: CoroutineScope,
    private val httpClient: OkHttpClient = defaultHttpClient(),
    private val apiBaseUrl: () -> String = { AppConfig.apiUrl },
    private val isDev: () -> Boolean = { AppConfig.isDev },
    private val installedVersionCode: () -> Int = { AppConfig.versionCode },
    private val isPlayStoreInstall: () -> Boolean = { false },
    private val clockMs: () -> Long = System::currentTimeMillis,
    private val ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
    val serverId: ServerId = ServerId.CLOUD,
    private val allowCloudFallback: Boolean = serverId.isCloud,
    initialSeedRelays: List<Relay> = emptyList(),
) {
    private val mutex = Mutex()
    private val _updateRequired = MutableStateFlow<MinimumVersionRequirement?>(null)
    val updateRequired: StateFlow<MinimumVersionRequirement?> = _updateRequired.asStateFlow()

    @Volatile
    private var seededRelays: List<Relay> = usableRelays(initialSeedRelays)
    private var askedAtMs: Long? = null
    private var lastFresh: Boolean = false
    private var reading: Deferred<List<Relay>>? = null

    suspend fun relays(): List<Relay> {
        val saved = readSavedRelays()
        val deferred =
            mutex.withLock {
                if (saved.isNotEmpty()) {
                    if (needsAskingLocked()) launchReadLocked()
                    return saved
                }
                if (needsAskingLocked() || reading == null) {
                    launchReadLocked()
                } else {
                    reading
                }
            }
        return deferred?.await() ?: fallbackRelays()
    }

    suspend fun relaySettings(): List<RelaySetting> =
        relays().map { relay ->
            val port = relay.quicPort?.takeIf { it in 1..65535 }?.toUShort()
            RelaySetting(url = relay.url, quicPort = port)
        }

    fun seedFromAuthConfig(network: WireNetwork?) {
        val usable = usableRelays(network?.relays.orEmpty())
        if (usable.isEmpty()) return
        seededRelays = usable
        network?.let(::writeSavedNetwork)
    }

    fun clearCache() {
        seededRelays = emptyList()
        askedAtMs = null
        lastFresh = false
        reading = null
        runCatching { storageFile.delete() }
    }

    fun askAgain() {
        if (!lastFresh) {
            askedAtMs = null
        }
    }

    private fun fallbackRelays(): List<Relay> =
        when {
            seededRelays.isNotEmpty() -> seededRelays
            allowCloudFallback -> DEFAULT_RELAYS
            else -> emptyList()
        }

    private fun needsAskingLocked(): Boolean {
        val asked = askedAtMs ?: return true
        val ttl = if (lastFresh) FRESH_FOR_MS else UNREACHED_FOR_MS
        return clockMs() - asked > ttl
    }

    private fun launchReadLocked(): Deferred<List<Relay>> {
        askedAtMs = clockMs()
        val job = scope.async(ioDispatcher) { fetchFromServer() }
        reading = job
        return job
    }

    private suspend fun fetchFromServer(): List<Relay> {
        val answer = fetchNetworkPayload()
        if (answer != null) {
            checkMinimum(answer.minimumVersions.android)
            val usable = usableRelays(answer.relays)
            if (usable.isNotEmpty()) {
                writeSavedNetwork(answer)
                lastFresh = true
                return usable
            }
        }
        lastFresh = false
        return readSavedRelays().ifEmpty { fallbackRelays() }
    }

    private fun fetchNetworkPayload(): WireNetwork? {
        val url = apiBaseUrl().trimEnd('/') + "/v1/network"
        val request = Request.Builder().url(url).get().build()
        return try {
            httpClient.newCall(request).execute().use { response ->
                if (!response.isSuccessful) return null
                val body = response.body?.string() ?: return null
                WireJson.decodeFromString<WireNetwork>(body)
            }
        } catch (_: Exception) {
            null
        }
    }

    private suspend fun readSavedRelays(): List<Relay> =
        withContext(ioDispatcher) {
            if (!storageFile.exists()) return@withContext emptyList()
            try {
                val parsed = WireJson.decodeFromString<WireNetwork>(storageFile.readText())
                usableRelays(parsed.relays)
            } catch (_: Exception) {
                emptyList()
            }
        }

    private fun writeSavedNetwork(network: WireNetwork) {
        try {
            writeAtomicBytes(storageFile, WireJson.encodeToString(network).toByteArray(Charsets.UTF_8))
        } catch (_: Exception) {
            // Relay caching is best-effort; in-memory relays remain valid.
        }
    }

    private fun checkMinimum(minimum: ChannelVersions) {
        if (isDev()) return
        val built = Versions.fromVersionCode(installedVersionCode()) ?: return
        val installed = if (isPlayStoreInstall()) Versions.base(built) else built
        val oldest = Versions.tooOld(installed, minimum)
        _updateRequired.value = oldest?.let { MinimumVersionRequirement(current = installed, minimum = it) }
    }

    private fun usableRelays(relays: List<Relay>): List<Relay> =
        relays.filter { it.url.startsWith("https://") || it.url.startsWith("http://") }

    companion object {
        val DEFAULT_RELAYS: List<Relay> =
            listOf(Relay(url = "https://relay.sikemux.com/", region = "default", quicPort = 7842))
        private const val FETCH_TIMEOUT_SECONDS = 3L
        private const val FRESH_FOR_MS = 5 * 60_000L
        private const val UNREACHED_FOR_MS = 30_000L

        private fun defaultHttpClient(): OkHttpClient =
            OkHttpClient.Builder()
                .connectTimeout(FETCH_TIMEOUT_SECONDS, TimeUnit.SECONDS)
                .readTimeout(FETCH_TIMEOUT_SECONDS, TimeUnit.SECONDS)
                .callTimeout(FETCH_TIMEOUT_SECONDS, TimeUnit.SECONDS)
                .build()
    }
}
