package com.nodelike.sikemux.core

import android.os.Build
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.async
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import uniffi.sikemux_mobile.Device
import uniffi.sikemux_mobile.DeviceIdentity
import uniffi.sikemux_mobile.DeviceInterface
import uniffi.sikemux_mobile.MobileException
import uniffi.sikemux_mobile.RelaySetting
import uniffi.sikemux_mobile.newDeviceKey
import java.util.concurrent.atomic.AtomicBoolean

class IdentityDamagedException :
    Exception("This phone's key is damaged; reinstall the app to connect again.")

class DeviceIdentityStore(
    private val vault: KeyValueVault,
    private val relayDirectory: RelayDirectory,
    private val scope: CoroutineScope,
    private val ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
    val serverId: ServerId = ServerId.CLOUD,
    private val defaultDeviceName: () -> String = {
        chooseAndroidDeviceName(emptyList(), Build.MANUFACTURER, Build.MODEL)
    },
    private val installationIdProvider: () -> String? = { null },
    private val createDevice: suspend (DeviceIdentity, List<RelaySetting>) -> DeviceInterface = { id, relays ->
        Device.create(identity = id, relays = relays)
    },
    private val generateKeyBytes: () -> ByteArray = {
        ensureNativeCoreLoaded()
        newDeviceKey()
    },
    private val keyIdForBytes: (ByteArray) -> String = { bytes ->
        ensureNativeCoreLoaded()
        DeviceIdentity(key = bytes).id()
    },
    private val createIdentity: (ByteArray) -> DeviceIdentity = { bytes ->
        ensureNativeCoreLoaded()
        DeviceIdentity(key = bytes)
    },
    private val onlineWaitMs: Long = ONLINE_WAIT_MS,
) {
    private val deviceKeyItem =
        if (serverId.isCloud) DEVICE_KEY_ITEM else "$DEVICE_KEY_ITEM.${serverId.value}"
    private val replacedKeysItem =
        if (serverId.isCloud) REPLACED_KEYS_ITEM else "$REPLACED_KEYS_ITEM.${serverId.value}"
    private val identityMutex = Mutex()
    private val mutex = Mutex()
    private var cachedIdentity: DeviceIdentity? = null
    private var online: Deferred<DeviceInterface>? = null
    private var ready: DeviceInterface? = null
    private var closing: Job? = null
    private var refreshing: Job? = null
    private var generation: Long = 0L
    private var joiningCount: Int = 0

    fun warmUpNativeCore() {
        scope.launch(ioDispatcher) {
            ensureNativeCoreLoaded()
        }
    }

    suspend fun deviceName(): String =
        withContext(ioDispatcher) {
            vault.read(DEVICE_NAME_KEY)?.takeIf { it.isNotBlank() } ?: defaultDeviceName()
        }

    suspend fun setDeviceName(name: String) =
        withContext(ioDispatcher) {
            val trimmed = name.trim()
            if (trimmed.isEmpty()) {
                vault.delete(DEVICE_NAME_KEY)
            } else {
                vault.write(DEVICE_NAME_KEY, trimmed)
            }
        }

    suspend fun deviceIdentity(): DeviceIdentity =
        identityMutex.withLock {
            cachedIdentity?.let { return it }
            val keyBytes = withContext(ioDispatcher) { loadOrCreateKeyBytes() }
            val created = createIdentity(keyBytes)
            cachedIdentity = created
            created
        }

    suspend fun keyHex(): String = withContext(ioDispatcher) { loadOrCreateKeyBytes().toLowerHex() }

    suspend fun device(): DeviceInterface {
        val existing =
            mutex.withLock {
                val active = online
                val refreshJob = refreshing
                if (active != null) active to refreshJob else null
            }
        if (existing != null) {
            existing.second?.join()
            return existing.first.await()
        }
        return bringDeviceOnline()
    }

    suspend fun <T> whileJoining(work: suspend (DeviceInterface) -> T): T {
        mutex.withLock { joiningCount += 1 }
        return try {
            work(device())
        } finally {
            mutex.withLock { joiningCount = (joiningCount - 1).coerceAtLeast(0) }
        }
    }

    fun goOffline(): Job? =
        scope.launch(ioDispatcher, start = CoroutineStart.UNDISPATCHED) {
            val closeJob =
                mutex.withLock {
                    if (joiningCount > 0) return@launch
                    startGoOfflineLocked()
                }
            closeJob?.join()
        }

    fun notifyNetworkChange() {
        relayDirectory.askAgain()
        scope.launch(ioDispatcher) {
            val active = mutex.withLock { ready } ?: return@launch
            runCatching { active.networkChanged() }
        }
    }

    fun refreshDevice(): Job {
        relayDirectory.askAgain()
        return scope.launch(ioDispatcher, start = CoroutineStart.UNDISPATCHED) {
            val workJob =
                mutex.withLock {
                    if (joiningCount > 0) return@launch
                    val active = ready
                    if (active != null) startRefreshLocked(active) else startGoOfflineLocked()
                }
            workJob?.join()
        }
    }

    fun installationId(): String? = installationIdProvider()?.takeIf { DEVICE_KEY_PATTERN.matches(it) }

    suspend fun replacedKeys(): List<String> = withContext(ioDispatcher) { readReplacedKeys() }

    suspend fun clearReplacedKeys(sent: List<String>) {
        if (sent.isEmpty()) return
        val drop = sent.toSet()
        withContext(ioDispatcher) {
            val remaining = readReplacedKeys().filterNot { it in drop }
            if (remaining.isEmpty()) {
                vault.delete(replacedKeysItem)
            } else {
                vault.write(replacedKeysItem, remaining.joinToString(","))
            }
        }
    }

    suspend fun clearServerIdentity() {
        withContext(ioDispatcher) {
            vault.delete(deviceKeyItem)
            vault.delete(replacedKeysItem)
        }
        identityMutex.withLock { cachedIdentity = null }
        goOffline()?.join()
    }

    suspend fun rotateKey() {
        withContext(ioDispatcher) {
            val previousId =
                runCatching {
                    val stored = vault.read(deviceKeyItem)
                    if (stored != null && stored.length == 64) {
                        stored.decodeHexOrNull()?.let(keyIdForBytes)
                    } else {
                        null
                    }
                }.getOrNull()
            if (previousId != null && DEVICE_KEY_PATTERN.matches(previousId)) {
                val updated =
                    (readReplacedKeys().filterNot { it == previousId } + previousId)
                        .takeLast(MAX_REPLACED_KEYS)
                vault.write(replacedKeysItem, updated.joinToString(","))
            }
            vault.delete(deviceKeyItem)
        }
        identityMutex.withLock { cachedIdentity = null }
        goOffline()?.join()
    }

    private sealed interface OnlineAttempt {
        data class Existing(val deferred: Deferred<DeviceInterface>, val refreshJob: Job?) : OnlineAttempt

        data class Created(val deferred: Deferred<DeviceInterface>, val completed: AtomicBoolean) : OnlineAttempt
    }

    private suspend fun bringDeviceOnline(): DeviceInterface {
        val identity = deviceIdentity()
        val attempt =
            mutex.withLock {
                val active = online
                if (active != null) {
                    OnlineAttempt.Existing(active, refreshing)
                } else {
                    val currentGen = generation
                    val previousClose = closing
                    val completed = AtomicBoolean(false)
                    lateinit var deferred: Deferred<DeviceInterface>
                    deferred =
                        scope.async(ioDispatcher, start = CoroutineStart.LAZY) {
                            runOnlineAttempt(identity, currentGen, previousClose, deferred, completed)
                        }
                    online = deferred
                    deferred.start()
                    OnlineAttempt.Created(deferred, completed)
                }
            }
        return when (attempt) {
            is OnlineAttempt.Existing -> {
                attempt.refreshJob?.join()
                attempt.deferred.await()
            }
            is OnlineAttempt.Created -> {
                val timeoutJob = scheduleOnlineTimeout(attempt.deferred, attempt.completed)
                attempt.deferred.invokeOnCompletion { timeoutJob.cancel() }
                attempt.deferred.await()
            }
        }
    }

    private suspend fun runOnlineAttempt(
        identity: DeviceIdentity,
        expectedGen: Long,
        previousClose: Job?,
        self: Deferred<DeviceInterface>,
        completed: AtomicBoolean,
    ): DeviceInterface =
        try {
            val created = bindOnlineDevice(identity, expectedGen, previousClose)
            val kept =
                mutex.withLock {
                    if (online === self && generation == expectedGen) {
                        ready = created
                        completed.set(true)
                        true
                    } else {
                        false
                    }
                }
            if (!kept) {
                scope.launch(ioDispatcher) { runCatching { created.goOffline() } }
                throw MobileException.Connection("The network changed.")
            }
            created
        } catch (error: Throwable) {
            withContext(NonCancellable) {
                mutex.withLock {
                    if (online === self) {
                        online = null
                        ready = null
                    }
                }
            }
            throw error
        } finally {
            completed.set(true)
        }

    private suspend fun bindOnlineDevice(
        identity: DeviceIdentity,
        expectedGen: Long,
        previousClose: Job?,
    ): DeviceInterface {
        previousClose?.join()
        if (relayDirectory.updateRequired.value != null) {
            throw MobileException.Outdated(macIsOlder = false)
        }
        if (expectedGen != mutex.withLock { generation }) {
            throw MobileException.Connection("The network changed.")
        }
        val relays = relayDirectory.relaySettings()
        return createDevice(identity, relays)
    }

    private fun startGoOfflineLocked(): Job? {
        generation += 1
        val going = online
        online = null
        ready = null
        if (going == null) return null
        val priorClose = closing
        val next =
            scope.launch(ioDispatcher) {
                priorClose?.join()
                withTimeoutOrNull(CLOSE_WAIT_MS) {
                    val active = runCatching { going.await() }.getOrNull() ?: return@withTimeoutOrNull
                    active.goOffline()
                }
            }
        closing = next
        return next
    }

    private fun startRefreshLocked(active: DeviceInterface): Job {
        val prior = refreshing
        val next =
            scope.launch(ioDispatcher) {
                prior?.join()
                val relays = relayDirectory.relaySettings()
                withTimeoutOrNull(REFRESH_WAIT_MS) { active.refresh(relays) }
            }
        refreshing = next
        return next
    }

    private fun scheduleOnlineTimeout(
        coming: Deferred<DeviceInterface>,
        completed: AtomicBoolean,
    ): Job =
        scope.launch(ioDispatcher) {
            delay(onlineWaitMs)
            if (completed.get()) return@launch
            mutex.withLock {
                if (online === coming && !completed.get()) {
                    online = null
                    ready = null
                }
            }
        }

    private fun readReplacedKeys(): List<String> =
        vault
            .read(replacedKeysItem)
            .orEmpty()
            .split(',')
            .map(String::trim)
            .filter { DEVICE_KEY_PATTERN.matches(it) }
            .distinct()
            .takeLast(MAX_REPLACED_KEYS)

    private fun loadOrCreateKeyBytes(): ByteArray {
        val stored = vault.read(deviceKeyItem)
        if (stored != null) {
            if (stored.length != 64) throw IdentityDamagedException()
            return stored.decodeHexOrNull() ?: throw IdentityDamagedException()
        }
        val generated = generateKeyBytes()
        require(generated.size == 32) { "Expected 32-byte device key, got ${generated.size}" }
        vault.write(deviceKeyItem, generated.toLowerHex())
        return generated
    }

    companion object {
        private const val DEVICE_KEY_ITEM = "sikemux.device-key"
        private const val DEVICE_NAME_KEY = "sikemux.device-name"
        private const val REPLACED_KEYS_ITEM = "sikemux.replaced-keys"
        private const val MAX_REPLACED_KEYS = 8
        private const val ONLINE_WAIT_MS = 12_000L
        private const val CLOSE_WAIT_MS = 200L
        private const val REFRESH_WAIT_MS = 3_000L
        private val DEVICE_KEY_PATTERN = Regex("^[0-9a-f]{64}$")

        private val nativeLoaded = AtomicBoolean(false)

        fun ensureNativeCoreLoaded() {
            if (nativeLoaded.compareAndSet(false, true)) {
                try {
                    System.loadLibrary("sikemux_mobile")
                } catch (error: UnsatisfiedLinkError) {
                    nativeLoaded.set(false)
                    throw error
                }
            }
        }
    }
}
