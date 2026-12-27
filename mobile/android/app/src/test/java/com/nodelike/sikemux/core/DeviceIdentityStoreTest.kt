package com.nodelike.sikemux.core

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import okhttp3.OkHttpClient
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertNotEquals
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertSame
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import uniffi.sikemux_mobile.Connection
import uniffi.sikemux_mobile.CoreListener
import uniffi.sikemux_mobile.DeviceIdentity
import uniffi.sikemux_mobile.DeviceInterface
import uniffi.sikemux_mobile.JoinAnswer
import uniffi.sikemux_mobile.NoHandle
import uniffi.sikemux_mobile.RelaySetting
import java.io.File
import java.nio.file.Files
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger

class DeviceIdentityStoreTest {
    private class FakeDevice(
        private val deviceId: String = "fake-device",
    ) : DeviceInterface {
        val offlineCalls = AtomicInteger(0)
        val refreshCalls = AtomicInteger(0)

        override suspend fun goOffline() {
            offlineCalls.incrementAndGet()
        }

        override suspend fun connect(
            core: String,
            listener: CoreListener,
        ): Connection = throw UnsupportedOperationException()

        override fun id(): String = deviceId

        override suspend fun join(
            core: String,
            ticket: String,
            name: String,
            platform: String,
        ): JoinAnswer = throw UnsupportedOperationException()

        override suspend fun networkChanged() = Unit

        override suspend fun refresh(relays: List<RelaySetting>) {
            refreshCalls.incrementAndGet()
        }
    }

    private class MemoryVault(
        private val onFirstRead: (() -> Unit)? = null,
    ) : KeyValueVault {
        private val entries = mutableMapOf<String, String>()
        private val readCount = AtomicInteger(0)

        override fun read(key: String): String? {
            if (readCount.incrementAndGet() == 1) onFirstRead?.invoke()
            return entries[key]
        }

        override fun write(
            key: String,
            value: String,
        ) {
            entries[key] = value
        }

        override fun delete(key: String) {
            entries.remove(key)
        }
    }

    private fun seededRelayDirectory(
        tempDir: File,
        scope: CoroutineScope,
    ): RelayDirectory {
        val relay =
            RelayDirectory(
                storageFile = File(tempDir, "relays.json"),
                scope = scope,
                httpClient = OkHttpClient(),
                apiBaseUrl = { "http://127.0.0.1:1" },
                isDev = { true },
            )
        relay.seedFromAuthConfig(
            WireNetwork(
                relays = listOf(Relay(url = "https://relay.example/", region = "test", quicPort = 7842)),
            ),
        )
        return relay
    }

    @Test
    fun prefersFriendlyAndroidNameOverRawModelCode() {
        assertEquals(
            "Xiaomi 17 Pro",
            chooseAndroidDeviceName(
                candidates = listOf("Xiaomi 17 Pro", "25098PN5AC"),
                manufacturer = "Xiaomi",
                model = "25098PN5AC",
            ),
        )
        assertEquals(
            "Xiaomi 17 Pro",
            chooseAndroidDeviceName(
                candidates = listOf("25098PN5AC", "Xiaomi 17 Pro"),
                manufacturer = "Xiaomi",
                model = "25098PN5AC",
            ),
        )
        assertEquals(
            "Pixel 9 Pro",
            chooseAndroidDeviceName(
                candidates = listOf("Pixel 9 Pro"),
                manufacturer = "Google",
                model = "Pixel 9 Pro",
            ),
        )
        assertEquals(
            "Xiaomi 25098PN5AC",
            chooseAndroidDeviceName(
                candidates = listOf(null, " ", "25098PN5AC"),
                manufacturer = "Xiaomi",
                model = "25098PN5AC",
            ),
        )
    }

    @Test
    fun installationIdHashIsStableHexScopedByPackage() {
        val prod = hashInstallationId("com.nodelike.sikemux.mobile", "abc123")
        val prodAgain = hashInstallationId("com.nodelike.sikemux.mobile", "abc123")
        val dev = hashInstallationId("com.nodelike.sikemux.mobile.dev", "abc123")
        assertEquals(prod, prodAgain)
        assertTrue(prod != null && Regex("^[0-9a-f]{64}$").matches(prod))
        assertNotEquals(prod, dev)
        assertNull(hashInstallationId("com.nodelike.sikemux.mobile", " "))
    }

    @Test
    fun rotateKeyTracksRetiredPublicKeysAndClearsOnlySentOnes() =
        runBlocking {
            val scope = CoroutineScope(SupervisorJob())
            val tempDir = Files.createTempDirectory("sikemux-id-test").toFile()
            try {
                val vault = MemoryVault()
                val relay = RelayDirectory(File(tempDir, "relays.json"), scope, OkHttpClient())
                var counter = 0
                val store =
                    DeviceIdentityStore(
                        vault = vault,
                        relayDirectory = relay,
                        scope = scope,
                        generateKeyBytes = {
                            counter += 1
                            ByteArray(32) { counter.toByte() }
                        },
                        keyIdForBytes = { bytes -> bytes.toLowerHex() },
                    )

                val firstKey = store.keyHex()
                store.rotateKey()
                val secondKey = store.keyHex()
                store.rotateKey()

                assertEquals(listOf(firstKey, secondKey), store.replacedKeys())

                store.clearReplacedKeys(listOf(firstKey))
                assertEquals(listOf(secondKey), store.replacedKeys())

                store.clearReplacedKeys(listOf(secondKey))
                assertEquals(emptyList<String>(), store.replacedKeys())
            } finally {
                scope.cancel()
                tempDir.deleteRecursively()
            }
        }

    @Test
    fun concurrentBringDeviceOnlineDoesNotDeadlock() =
        runBlocking {
            val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
            val tempDir = Files.createTempDirectory("sikemux-concurrent-online").toFile()
            try {
                val firstEnteredIdentity = CountDownLatch(1)
                val releaseIdentity = CountDownLatch(1)
                val bindStarted = CompletableDeferred<Unit>()
                val bindGate = CompletableDeferred<DeviceInterface>()
                val createCount = AtomicInteger(0)
                val expected = FakeDevice("dual-host-device")

                val vault =
                    MemoryVault(
                        onFirstRead = {
                            firstEnteredIdentity.countDown()
                            releaseIdentity.await(5, TimeUnit.SECONDS)
                        },
                    )
                val store =
                    DeviceIdentityStore(
                        vault = vault,
                        relayDirectory = seededRelayDirectory(tempDir, scope),
                        scope = scope,
                        ioDispatcher = Dispatchers.IO,
                        createDevice = { _, _ ->
                            createCount.incrementAndGet()
                            bindStarted.complete(Unit)
                            bindGate.await()
                        },
                        generateKeyBytes = { ByteArray(32) { 0x11 } },
                        keyIdForBytes = { bytes -> bytes.toLowerHex() },
                        createIdentity = { DeviceIdentity(NoHandle) },
                        onlineWaitMs = 5_000L,
                    )

                val first = async(Dispatchers.Default) { store.device() }
                assertTrue(firstEnteredIdentity.await(5, TimeUnit.SECONDS))

                // Queue the second caller on device() while the first is loading identity so
                // both miss the fast path and enter bringDeviceOnline() concurrently.
                val second = async(Dispatchers.Default) { store.device() }
                delay(50)
                releaseIdentity.countDown()

                withTimeout(3_000L) {
                    bindStarted.await()
                    delay(50)
                    bindGate.complete(expected)
                    assertSame(expected, first.await())
                    assertSame(expected, second.await())
                }
                assertEquals(1, createCount.get())
            } finally {
                scope.cancel()
                tempDir.deleteRecursively()
            }
        }

    @Test
    fun concurrentOnlineTimeoutClearsStateAndRecovers() =
        runBlocking {
            val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
            val tempDir = Files.createTempDirectory("sikemux-timeout-online").toFile()
            try {
                val firstEnteredIdentity = CountDownLatch(1)
                val releaseIdentity = CountDownLatch(1)
                val firstBindStarted = CompletableDeferred<Unit>()
                val firstBindGate = CompletableDeferred<DeviceInterface>()
                val createCount = AtomicInteger(0)
                val staleDevice = FakeDevice("stale-device")
                val freshDevice = FakeDevice("fresh-device")

                val vault =
                    MemoryVault(
                        onFirstRead = {
                            firstEnteredIdentity.countDown()
                            releaseIdentity.await(5, TimeUnit.SECONDS)
                        },
                    )
                val store =
                    DeviceIdentityStore(
                        vault = vault,
                        relayDirectory = seededRelayDirectory(tempDir, scope),
                        scope = scope,
                        ioDispatcher = Dispatchers.IO,
                        createDevice = { _, _ ->
                            if (createCount.incrementAndGet() == 1) {
                                firstBindStarted.complete(Unit)
                                firstBindGate.await()
                            } else {
                                freshDevice
                            }
                        },
                        generateKeyBytes = { ByteArray(32) { 0x22 } },
                        keyIdForBytes = { bytes -> bytes.toLowerHex() },
                        createIdentity = { DeviceIdentity(NoHandle) },
                        onlineWaitMs = 150L,
                    )

                val first = async(Dispatchers.Default) { runCatching { store.device() } }
                assertTrue(firstEnteredIdentity.await(5, TimeUnit.SECONDS))
                val second = async(Dispatchers.Default) { runCatching { store.device() } }
                delay(50)
                releaseIdentity.countDown()

                withTimeout(3_000L) {
                    firstBindStarted.await()
                    // Wait until the timeout clears online without deadlocking.
                    while (store.onlineAttempt != null) {
                        delay(10L)
                    }

                    val recovered = store.device()
                    assertSame(freshDevice, recovered)
                    assertEquals(2, createCount.get())

                    // When the timed-out bind eventually finishes, it must close its stale device.
                    firstBindGate.complete(staleDevice)
                    assertTrue(first.await().isFailure)
                    assertTrue(second.await().isFailure)
                    repeat(40) {
                        if (staleDevice.offlineCalls.get() > 0) return@repeat
                        delay(25L)
                    }
                    assertEquals(1, staleDevice.offlineCalls.get())
                }
            } finally {
                scope.cancel()
                tempDir.deleteRecursively()
            }
        }

    @Test
    fun cancelledFirstCallerStillCleansUpFailedOnlineAttempt() =
        runBlocking {
            val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
            val tempDir = Files.createTempDirectory("sikemux-cancel-fail").toFile()
            try {
                val bindStarted = CompletableDeferred<Unit>()
                val releaseFailure = CompletableDeferred<Unit>()
                val createCount = AtomicInteger(0)
                val recoveredDevice = FakeDevice("recovered-device")

                val store =
                    DeviceIdentityStore(
                        vault = MemoryVault(),
                        relayDirectory = seededRelayDirectory(tempDir, scope),
                        scope = scope,
                        ioDispatcher = Dispatchers.IO,
                        createDevice = { _, _ ->
                            if (createCount.incrementAndGet() == 1) {
                                bindStarted.complete(Unit)
                                releaseFailure.await()
                                throw IllegalStateException("transient bind failure")
                            } else {
                                recoveredDevice
                            }
                        },
                        generateKeyBytes = { ByteArray(32) { 0x33 } },
                        keyIdForBytes = { bytes -> bytes.toLowerHex() },
                        createIdentity = { DeviceIdentity(NoHandle) },
                        onlineWaitMs = 5_000L,
                    )

                val first = async(Dispatchers.Default) { store.device() }
                withTimeout(3_000L) {
                    bindStarted.await()
                    val failedAttempt = checkNotNull(store.onlineAttempt)
                    first.cancel()
                    releaseFailure.complete(Unit)
                    failedAttempt.join()
                    first.join()

                    assertSame(recoveredDevice, store.device())
                    assertEquals(2, createCount.get())
                }
            } finally {
                scope.cancel()
                tempDir.deleteRecursively()
            }
        }

    @Test
    fun dualHostResumeAfterAwayWithRefreshDeviceRecoversCleanly() =
        runBlocking {
            val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
            val tempDir = Files.createTempDirectory("sikemux-resume-away").toFile()
            try {
                val createCount = AtomicInteger(0)
                val store =
                    DeviceIdentityStore(
                        vault = MemoryVault(),
                        relayDirectory = seededRelayDirectory(tempDir, scope),
                        scope = scope,
                        ioDispatcher = Dispatchers.IO,
                        createDevice = { _, _ ->
                            delay(20L)
                            FakeDevice("device-${createCount.incrementAndGet()}")
                        },
                        generateKeyBytes = { ByteArray(32) { 0x44 } },
                        keyIdForBytes = { bytes -> bytes.toLowerHex() },
                        createIdentity = { DeviceIdentity(NoHandle) },
                        onlineWaitMs = 5_000L,
                    )

                // Warm identity and initial device.
                store.device()

                repeat(15) {
                    store.goOffline()?.join()
                    // Mirrors HubPlatformBridge.resumeAfterAway(): refreshDevice() followed immediately
                    // by opening two paired hosts concurrently.
                    store.refreshDevice()
                    val hostA = async(Dispatchers.Default) { store.device() }
                    val hostB = async(Dispatchers.Default) { store.device() }
                    withTimeout(3_000L) {
                        val a = hostA.await()
                        val b = hostB.await()
                        assertSame(a, b)
                    }
                }
            } finally {
                scope.cancel()
                tempDir.deleteRecursively()
            }
        }
}
