package com.nodelike.sikemux.core

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import okhttp3.OkHttpClient
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertInstanceOf
import org.junit.jupiter.api.Assertions.assertNotNull
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import uniffi.sikemux_mobile.Connection
import uniffi.sikemux_mobile.CoreListener
import uniffi.sikemux_mobile.DeviceIdentity
import uniffi.sikemux_mobile.DeviceInterface
import uniffi.sikemux_mobile.JoinAnswer
import uniffi.sikemux_mobile.MobileException
import uniffi.sikemux_mobile.NoHandle
import uniffi.sikemux_mobile.RelaySetting
import java.io.File
import java.nio.file.Files

class HostJoinsTest {
    private val validCore = "a1b2c3d4".repeat(8)
    private val secondCore = "b2c3d4e5".repeat(8)

    private class MemoryVault : KeyValueVault {
        private val entries = mutableMapOf<String, String>()

        override fun read(key: String): String? = entries[key]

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

    private class FakeJoinDevice(
        private val onJoin: suspend (core: String) -> JoinAnswer = { JoinAnswer.Allowed("full") },
    ) : DeviceInterface {
        override suspend fun goOffline() = Unit

        override suspend fun connect(
            core: String,
            listener: CoreListener,
        ): Connection = throw UnsupportedOperationException()

        override fun id(): String = "fake-phone"

        override suspend fun join(
            core: String,
            ticket: String,
            name: String,
            platform: String,
        ): JoinAnswer = onJoin(core)

        override suspend fun networkChanged() = Unit

        override suspend fun refresh(relays: List<RelaySetting>) = Unit
    }

    private fun testHarness(
        tempDir: File,
        scope: CoroutineScope,
        ioDispatcher: CoroutineDispatcher = Dispatchers.Unconfined,
        onJoin: suspend (core: String) -> JoinAnswer = { JoinAnswer.Allowed("full") },
        onJoinedHost: (String) -> Unit = {},
    ): Pair<HostJoins, Hub> {
        val relay =
            RelayDirectory(
                storageFile = File(tempDir, "relays.json"),
                scope = scope,
                httpClient = OkHttpClient(),
                apiBaseUrl = { "http://127.0.0.1:1" },
                isDev = { true },
                ioDispatcher = ioDispatcher,
            ).apply {
                seedFromAuthConfig(
                    WireNetwork(
                        relays = listOf(Relay(url = "https://relay.example/", region = "test", quicPort = 7842)),
                    ),
                )
            }
        val identityStore =
            DeviceIdentityStore(
                vault = MemoryVault(),
                relayDirectory = relay,
                scope = scope,
                ioDispatcher = ioDispatcher,
                defaultDeviceName = { "Pixel Test" },
                createDevice = { _, _ -> FakeJoinDevice(onJoin) },
                generateKeyBytes = { ByteArray(32) { 0x11 } },
                keyIdForBytes = { bytes -> bytes.toLowerHex() },
                createIdentity = { DeviceIdentity(NoHandle) },
            )
        val hub =
            Hub(
                identityStore = identityStore,
                pairedStore = PairedStore(File(tempDir, "paired.json"), ioDispatcher),
                keptView = KeptView(File(tempDir, "kept"), scope, ioDispatcher),
                relayDirectory = relay,
                scope = scope,
                mainDispatcher = Dispatchers.Unconfined,
                defaultDispatcher = Dispatchers.Unconfined,
            )
        val joins =
            HostJoins(
                heldFile = File(tempDir, "held-hosts.json"),
                identityStore = identityStore,
                hub = hub,
                fetchTicketJson = { "{}" },
                scope = scope,
                ioDispatcher = ioDispatcher,
                onJoinedHost = onJoinedHost,
            )
        return joins to hub
    }

    @Test
    fun `parses custom scheme and https host pairing links`() {
        val direct =
            PairingLink.parse(
                "sikemux://pair/$validCore?name=Studio%20Mac&addr=192.168.1.42:9876",
            )
        val pair = assertInstanceOf(PairingLink.HostPair::class.java, direct)
        assertEquals(validCore, pair.core)
        assertEquals("Studio Mac", pair.name)
        assertEquals("192.168.1.42:9876", pair.address)

        val devJoin = PairingLink.parse("sikemux-dev://join?core=${validCore.uppercase()}&ticket=%7B%7D")
        val devPair = assertInstanceOf(PairingLink.HostPair::class.java, devJoin)
        assertEquals(validCore, devPair.core)
        assertEquals("{}", devPair.ticketJson)

        val httpsPairing = PairingLink.parse("https://sikemux.com/device/$validCore/pairing?name=Mini")
        val webPair = assertInstanceOf(PairingLink.HostPair::class.java, httpsPairing)
        assertEquals(validCore, webPair.core)
        assertEquals("Mini", webPair.name)
    }

    @Test
    fun `parses host sign-in and encrypted share links`() {
        val signIn = PairingLink.parse("sikemux://host-sign-in?code=bcdf-ghjk")
        val hostSignIn = assertInstanceOf(PairingLink.HostSignIn::class.java, signIn)
        assertEquals("BCDF-GHJK", hostSignIn.code)

        val share = PairingLink.parse("https://sikemux.com/share/shr_1234#secretFragmentKey")
        val shareLink = assertInstanceOf(PairingLink.ShareChat::class.java, share)
        assertEquals("shr_1234", shareLink.shareId)
        assertEquals("secretFragmentKey", shareLink.fragmentKey)
    }

    @Test
    fun `rejects invalid hosts schemes short keys and shares without fragment key`() {
        assertNull(PairingLink.parse(""))
        assertNull(PairingLink.parse("http://sikemux.com/pair/$validCore"))
        assertNull(PairingLink.parse("https://user:pass@evil.example.com/pair/$validCore"))
        assertNull(PairingLink.parse("https://evil.example.com/unknown/$validCore"))
        assertNull(PairingLink.parse("sikemux://pair/not-a-64-hex-key"))
        assertNull(PairingLink.parse("https://sikemux.com/share/shr_1234"))
    }

    @Test
    fun `maps host join refusal reasons to user-facing copy`() {
        val clock = HostJoins.refusalFailure("Studio Mac", "expired")
        assertTrue(clock.detail.contains("clock", ignoreCase = true))

        val revoked = HostJoins.refusalFailure("Studio Mac", "revoked")
        assertTrue(revoked.detail.contains("removed", ignoreCase = true))

        val unknown = HostJoins.refusalFailure("Studio Mac", "rate_limited")
        assertTrue(unknown.detail.contains("rate_limited"))
    }

    @Test
    fun `approval copy waits past the client dial timeout`() {
        assertTrue(HostJoins.ASKING_AFTER_MS > WAITS.STEP_TIMEOUT_SECONDS * 1_000L)
    }

    @Test
    fun `forgetServer clears held hosts on disk so re-login does not resurrect forgotten state`() =
        runBlocking {
            val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
            val tempDir = Files.createTempDirectory("sikemux-joins-signout").toFile()
            try {
                val (joins, hub) = testHarness(tempDir, scope)
                hub.reloadDevices()
                joins.followAccount("user_1")

                joins.forgotHost(validCore, ServerId.CLOUD)
                val heldFile = File(tempDir, "held-hosts.json")
                assertTrue(heldFile.exists())
                val stopped = assertInstanceOf(HostJoinState.Stopped::class.java, joins.states.value[validCore])
                assertTrue(stopped.failure.held)

                joins.forgetServer(ServerId.CLOUD)
                joins.followAccounts(emptyMap())
                assertFalse(heldFile.exists())
                assertTrue(joins.states.value.isEmpty())

                joins.followAccount("user_1")
                assertNull(joins.states.value[validCore])

                val (freshJoins, _) = testHarness(tempDir, scope)
                freshJoins.followAccount("user_1")
                assertNull(freshJoins.states.value[validCore])
            } finally {
                scope.cancel()
                tempDir.deleteRecursively()
            }
        }

    @Test
    fun `retrying and rejoining a held host clears it from held-hosts on disk`() =
        runBlocking {
            val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
            val tempDir = Files.createTempDirectory("sikemux-joins-rejoin").toFile()
            try {
                val joined = CompletableDeferred<String>()
                val (joins, hub) =
                    testHarness(
                        tempDir = tempDir,
                        scope = scope,
                        onJoin = { JoinAnswer.Allowed("full") },
                        onJoinedHost = { joined.complete(it) },
                    )
                hub.reloadDevices()
                joins.followAccount("user_1")

                joins.forgotHost(validCore, ServerId.CLOUD)
                val heldFile = File(tempDir, "held-hosts.json")
                assertTrue(heldFile.exists())

                joins.retry(AccountHostDescriptor(key = validCore, name = "Studio Mac"))
                assertEquals(validCore, withTimeout(3_000L) { joined.await() })
                assertNull(joins.states.value[validCore])
                assertNotNull(hub.device(validCore))
                assertFalse(heldFile.exists())

                val (freshJoins, _) = testHarness(tempDir, scope)
                freshJoins.followAccount("user_1")
                assertNull(freshJoins.states.value[validCore])
            } finally {
                scope.cancel()
                tempDir.deleteRecursively()
            }
        }

    @Test
    fun `forgetServer removes only that server's held hosts when multiple servers are signed in`() =
        runBlocking {
            val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
            val tempDir = Files.createTempDirectory("sikemux-joins-multi").toFile()
            try {
                val enterprise = ServerId("srv_enterprise")
                val (joins, hub) = testHarness(tempDir, scope)
                hub.reloadDevices()
                joins.followAccounts(mapOf(ServerId.CLOUD to "cloud_user", enterprise to "ent_user"))

                joins.forgotHost(validCore, ServerId.CLOUD)
                joins.forgotHost(secondCore, enterprise)
                val cloudFile = File(tempDir, "held-hosts.json")
                val enterpriseFile = File(tempDir, "held-hosts-srv_enterprise.json")
                assertTrue(cloudFile.exists())
                assertTrue(enterpriseFile.exists())

                joins.forgetServer(enterprise)
                assertFalse(enterpriseFile.exists())
                assertTrue(cloudFile.exists())
                assertNull(joins.states.value[secondCore])
                assertInstanceOf(HostJoinState.Stopped::class.java, joins.states.value[validCore])

                joins.followAccounts(mapOf(ServerId.CLOUD to "cloud_user", enterprise to "ent_user"))
                assertNull(joins.states.value[secondCore])
                assertInstanceOf(HostJoinState.Stopped::class.java, joins.states.value[validCore])
            } finally {
                scope.cancel()
                tempDir.deleteRecursively()
            }
        }

    @Test
    fun `retrying a held host clears held-hosts even if the retry hits a transient error`() =
        runBlocking {
            val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
            val tempDir = Files.createTempDirectory("sikemux-joins-transient").toFile()
            try {
                val (joins, hub) =
                    testHarness(
                        tempDir = tempDir,
                        scope = scope,
                        onJoin = { throw MobileException.Connection("Host asleep") },
                    )
                hub.reloadDevices()
                joins.followAccount("user_1")

                joins.forgotHost(validCore, ServerId.CLOUD)
                val heldFile = File(tempDir, "held-hosts.json")
                assertTrue(heldFile.exists())

                joins.retry(AccountHostDescriptor(key = validCore, name = "Studio Mac"))
                val stoppedState =
                    withTimeout(3_000L) {
                        joins.states.first { it[validCore] is HostJoinState.Stopped }[validCore]
                    }
                val stopped = assertInstanceOf(HostJoinState.Stopped::class.java, stoppedState)
                assertFalse(stopped.failure.held)
                assertFalse(heldFile.exists())

                val (freshJoins, _) = testHarness(tempDir, scope)
                freshJoins.followAccount("user_1")
                assertNull(freshJoins.states.value[validCore])
            } finally {
                scope.cancel()
                tempDir.deleteRecursively()
            }
        }

    @Test
    fun `reads legacy store-build and cloud-prefixed held-hosts files and clears them on sign-out`() =
        runBlocking {
            val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
            val tempDir = Files.createTempDirectory("sikemux-joins-legacy").toFile()
            try {
                val heldFile = File(tempDir, "held-hosts.json")
                val failureJson =
                    """{"title":"Forgotten on this phone","detail":"Try again to use it here.","held":true}"""

                heldFile.writeText("""{"account":"user_1","hosts":{"$validCore":$failureJson}}""")
                val (storeJoins, _) = testHarness(tempDir, scope)
                storeJoins.followAccount("user_1")
                assertInstanceOf(HostJoinState.Stopped::class.java, storeJoins.states.value[validCore])

                heldFile.writeText("""{"account":"cloud:user_1","hosts":{"$validCore":$failureJson}}""")
                val (prefixedJoins, _) = testHarness(tempDir, scope)
                prefixedJoins.followAccount("user_1")
                assertInstanceOf(HostJoinState.Stopped::class.java, prefixedJoins.states.value[validCore])

                prefixedJoins.forgetServer(ServerId.CLOUD)
                assertFalse(heldFile.exists())
                prefixedJoins.followAccount("user_1")
                assertNull(prefixedJoins.states.value[validCore])
            } finally {
                scope.cancel()
                tempDir.deleteRecursively()
            }
        }

    @Test
    fun `forgotHost followed immediately by forgetServer linearizes disk delete under Dispatchers IO`() =
        runBlocking {
            val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
            val tempDir = Files.createTempDirectory("sikemux-joins-linear").toFile()
            try {
                val (joins, hub) = testHarness(tempDir, scope, ioDispatcher = Dispatchers.IO)
                hub.reloadDevices()
                val heldFile = File(tempDir, "held-hosts.json")

                repeat(15) {
                    joins.followAccount("user_1")
                    joins.forgotHost(validCore, ServerId.CLOUD)
                    joins.forgetServer(ServerId.CLOUD)
                    assertFalse(heldFile.exists())
                    assertNull(joins.states.value[validCore])

                    joins.followAccount("user_1")
                    assertNull(joins.states.value[validCore])
                }
            } finally {
                scope.cancel()
                tempDir.deleteRecursively()
            }
        }
}
