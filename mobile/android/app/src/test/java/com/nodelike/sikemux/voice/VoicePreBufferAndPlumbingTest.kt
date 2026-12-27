package com.nodelike.sikemux.voice

import com.nodelike.sikemux.core.Backdrop
import com.nodelike.sikemux.core.ChiefTarget
import com.nodelike.sikemux.core.DeviceAccess
import com.nodelike.sikemux.core.DeviceView
import com.nodelike.sikemux.core.FaceStyle
import com.nodelike.sikemux.core.Inbox
import com.nodelike.sikemux.core.Layout
import com.nodelike.sikemux.core.PairedDevice
import com.nodelike.sikemux.core.ProjectInfo
import com.nodelike.sikemux.core.WireJson
import com.nodelike.sikemux.core.Workspace
import com.nodelike.sikemux.notify.MemoryPrefs
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertNotNull
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import uniffi.sikemux_mobile.ConnectionInterface
import java.lang.reflect.Proxy
import java.util.concurrent.CopyOnWriteArrayList

class VoicePreBufferAndPlumbingTest {
    private class FakeCaptureHandle : VoiceCaptureHandle {
        var chunkSink: ((VoiceAudioChunk) -> Unit)? = null
        var startedCount = 0

        override fun start(
            preferVoiceRecognition: Boolean,
            onLevel: (Float) -> Unit,
            onChunk: (VoiceAudioChunk) -> Unit,
            onError: (String) -> Unit,
        ): Boolean {
            startedCount += 1
            chunkSink = onChunk
            return true
        }

        override fun stop(flushPending: Boolean): Job? {
            chunkSink = null
            return null
        }
    }

    private fun fakeConnection(
        isOpen: () -> Boolean = { true },
        onCall: (method: String, paramsJson: String) -> String,
    ): ConnectionInterface =
        Proxy.newProxyInstance(
            ConnectionInterface::class.java.classLoader,
            arrayOf(ConnectionInterface::class.java),
        ) { _, method, args ->
            when (method.name) {
                "isOpen" -> isOpen()
                "call" -> onCall(args[0] as String, args[1] as String)
                else -> error("Unexpected ConnectionInterface call: ${method.name}")
            }
        } as ConnectionInterface

    @Test
    fun `ring buffer enforces bounded byte cap and evicts oldest chunks in FIFO order`() {
        val ring = VoicePcmRingBuffer(maxBytes = 8)
        ring.append(VoiceAudioChunk(byteArrayOf(1, 2, 3, 4), 0.2f, sequence = 1L, isFinal = false))
        ring.append(VoiceAudioChunk(byteArrayOf(5, 6, 7, 8), 0.3f, sequence = 2L, isFinal = false))
        val afterThird = ring.append(VoiceAudioChunk(byteArrayOf(9, 10, 11, 12), 0.4f, sequence = 3L, isFinal = false))

        assertTrue(afterThird.truncated)
        assertEquals(8, afterThird.bufferedBytes)
        val drained = ring.drain()
        assertEquals(listOf(2L, 3L), drained.map { it.sequence })
        assertTrue(ring.isEmpty())
    }

    @Test
    fun `offline instant capture buffers locally and flushes in order once host connects`() =
        runBlocking {
            val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
            try {
                val uploadedSeqs = CopyOnWriteArrayList<Long>()
                val capture = FakeCaptureHandle()
                val hostReady = CompletableDeferred<ConnectionInterface?>()
                var openNow: ConnectionInterface? = null
                val conn =
                    fakeConnection { method, params ->
                        when (method) {
                            "voiceDictationStart" -> """{"sessionId":"vd-prebuf"}"""
                            "voiceDictationAudio" -> {
                                val seq =
                                    WireJson.parseToJsonElement(params).jsonObject["sequence"]?.jsonPrimitive
                                        ?.content?.toLong()
                                if (seq != null) uploadedSeqs += seq
                                "{}"
                            }
                            "voiceDictationStop" -> """{"sessionId":"vd-prebuf","polishedText":"Prebuffered hello."}"""
                            else -> "{}"
                        }
                    }
                val store =
                    VoiceStore(
                        prefs = MemoryPrefs(),
                        openConnections = { openNow?.let { listOf("host-1" to it) } ?: emptyList() },
                        deviceAccess = { DeviceAccess.FULL },
                        scope = scope,
                        ioDispatcher = Dispatchers.Unconfined,
                        capture = capture,
                        awaitHostConnection = { _, _ -> hostReady.await() },
                    )

                val delivered = CompletableDeferred<String>()
                store.startQuickDictation(DictationTarget.quick("host-1", "proj-a", "chief-a")) { text ->
                    delivered.complete(text)
                }

                // Capture is already live while the host is still offline.
                assertEquals(DictationPhase.LISTENING, store.state.value.dictation.phase)
                assertTrue(store.state.value.dictation.connectingHost)
                assertEquals(1, capture.startedCount)

                capture.chunkSink?.invoke(
                    VoiceAudioChunk(byteArrayOf(1, 2, 3, 4), 0.4f, sequence = 1L, isFinal = false),
                )
                capture.chunkSink?.invoke(
                    VoiceAudioChunk(byteArrayOf(5, 6, 7, 8), 0.5f, sequence = 2L, isFinal = false),
                )
                assertEquals(8, store.state.value.dictation.bufferedBytes)

                // Host connects mid-dictation: buffered chunks flush in exact FIFO order before live chunk 3.
                openNow = conn
                hostReady.complete(conn)
                capture.chunkSink?.invoke(
                    VoiceAudioChunk(byteArrayOf(9, 10, 11, 12), 0.6f, sequence = 3L, isFinal = true),
                )
                store.stopDictation(sendImmediately = false)

                assertEquals("Prebuffered hello.", withTimeout(2_000) { delivered.await() })
                assertEquals(listOf(1L, 2L, 3L), uploadedSeqs.toList())
            } finally {
                scope.cancel()
            }
        }

    @Test
    fun `stopping while host is unreachable retains buffered speech for retry`() =
        runBlocking {
            val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
            try {
                val capture = FakeCaptureHandle()
                var openNow: ConnectionInterface? = null
                val conn =
                    fakeConnection { method, _ ->
                        when (method) {
                            "voiceDictationStart" -> """{"sessionId":"vd-retry"}"""
                            "voiceDictationAudio" -> "{}"
                            "voiceDictationStop" -> """{"sessionId":"vd-retry","polishedText":"Saved offline note."}"""
                            else -> "{}"
                        }
                    }
                val store =
                    VoiceStore(
                        prefs = MemoryPrefs(),
                        openConnections = { openNow?.let { listOf("host-1" to it) } ?: emptyList() },
                        deviceAccess = { DeviceAccess.FULL },
                        scope = scope,
                        ioDispatcher = Dispatchers.Unconfined,
                        capture = capture,
                        awaitHostConnection = { _, _ -> openNow },
                    )

                val delivered = CompletableDeferred<String>()
                store.startQuickDictation(DictationTarget.quick("host-1", "proj-a", "chief-a")) { text ->
                    delivered.complete(text)
                }
                capture.chunkSink?.invoke(VoiceAudioChunk(byteArrayOf(1, 2, 3, 4), 0.4f, sequence = 1L, isFinal = true))
                store.stopDictation(sendImmediately = false)

                // Speech is retained in RETRY_PENDING instead of silently discarded.
                val retryState = store.state.value.dictation
                assertEquals(DictationPhase.RETRY_PENDING, retryState.phase)
                assertNotNull(retryState.retryPending)
                assertEquals(4, retryState.retryPending?.bufferedBytes)
                assertFalse(retryState.active)

                // Host comes back and retryPendingDictation delivers the retained transcript.
                openNow = conn
                store.retryPendingDictation()
                assertEquals("Saved offline note.", withTimeout(2_000) { delivered.await() })
                assertEquals(DictationPhase.IDLE, store.state.value.dictation.phase)
                assertNull(store.state.value.dictation.retryPending)
            } finally {
                scope.cancel()
            }
        }

    @Test
    fun `org-agnostic target resolver honors explicit, pinned, lastOpen, and most recent chief order`() {
        val watchHost = PairedDevice(core = "host-watch", access = DeviceAccess.WATCH, pairedAt = 1L, name = "Watch")
        val hostA = PairedDevice(core = "host-a", access = DeviceAccess.FULL, pairedAt = 1L, name = "Studio")
        val viewA =
            DeviceView(
                workspace =
                    Workspace(
                        projects =
                            listOf(
                                ProjectInfo(id = "proj-ops", name = "Ops", path = "/ops", chief = "chief-ops"),
                                ProjectInfo(id = "proj-finance", name = "Finance", path = "/fin", chief = "chief-fin"),
                            ),
                        launchers = emptyList(),
                        palette = emptyMap(),
                        backdrop = Backdrop(texture = false),
                    ),
                sessions = emptyList(),
                chats = emptyList(),
                attentions = emptyList(),
                recent = emptyList(),
                inbox =
                    Inbox(
                        items = emptyList(),
                        working = 0L,
                        away = false,
                        agentMessages = emptyMap(),
                        remoteAgents = emptyList(),
                        agents = emptyList(),
                        projects = emptyMap(),
                        needs = emptyMap(),
                    ),
                layout = Layout(),
                faceStyle = FaceStyle(on = true, pack = "all", shape = "mixed", motion = true),
                chiefTargets =
                    listOf(
                        ChiefTarget(
                            projectId = "proj-ops",
                            project = "Ops",
                            chatId = "chief-ops",
                            provider = "claude",
                            activeAt = 100L,
                        ),
                        ChiefTarget(
                            projectId = "proj-finance",
                            project = "Finance",
                            chatId = "chief-fin",
                            provider = "claude",
                            activeAt = 500L,
                        ),
                    ),
            )
        val hosts = listOf(watchHost to viewA, hostA to viewA)

        // (4) Most recently active full-access @Chief
        val recent = resolveDictationTarget(request = null, hosts = hosts, pinned = null, lastOpen = null)
        assertEquals("proj-finance", recent?.projectId)
        assertEquals(DictationTargetSource.MOST_RECENT_CHIEF, recent?.source)

        // (3) Last open project beats most recent
        val last =
            resolveDictationTarget(
                request = null,
                hosts = hosts,
                pinned = null,
                lastOpen = "host-a" to "proj-ops",
            )
        assertEquals("proj-ops", last?.projectId)
        assertEquals(DictationTargetSource.LAST_OPEN_PROJECT, last?.source)

        // (2) Pinned default beats last open
        val pinned =
            resolveDictationTarget(
                request = null,
                hosts = hosts,
                pinned = PinnedDictationProject("host-a", "proj-finance", "Finance"),
                lastOpen = "host-a" to "proj-ops",
            )
        assertEquals("proj-finance", pinned?.projectId)
        assertEquals(DictationTargetSource.PINNED_DEFAULT, pinned?.source)

        // (1) Explicit request beats pinned default
        val explicit =
            resolveDictationTarget(
                request = DictateRequest(core = "host-a", project = "Ops", source = "tile"),
                hosts = hosts,
                pinned = PinnedDictationProject("host-a", "proj-finance", "Finance"),
                lastOpen = "host-a" to "proj-finance",
            )
        assertEquals("proj-ops", explicit?.projectId)
        assertEquals(DictationTargetSource.EXPLICIT, explicit?.source)
    }

    @Test
    fun `hyperOS detection and behavioral lock-screen drop window behave accurately`() {
        val hyperOsProfile =
            OemDictationEnv.detectProfile(
                manufacturer = "Xiaomi",
                brand = "Xiaomi",
                readProp = { key ->
                    when (key) {
                        "ro.mi.os.version.name" -> "OS2.0.104.0"
                        "ro.mi.os.version.incremental" -> "OS2.0.104.0.VOCCNXM"
                        else -> null
                    }
                },
            )
        assertEquals(OemFamily.XIAOMI_HYPEROS, hyperOsProfile.family)
        assertTrue(hyperOsProfile.hyperOs.isHyperOs)
        assertTrue(hyperOsProfile.hyperOs.isChinaRom)

        val v816Profile =
            OemDictationEnv.detectProfile(
                manufacturer = "Xiaomi",
                brand = "Redmi",
                readProp = { key -> if (key == "ro.miui.ui.version.name") "V816" else null },
            )
        assertEquals(OemFamily.XIAOMI_HYPEROS, v816Profile.family)
        assertTrue(v816Profile.hyperOs.isHyperOs)
        assertFalse(v816Profile.hyperOs.isChinaRom)

        val pixelProfile =
            OemDictationEnv.detectProfile(manufacturer = "Google", brand = "google", readProp = { null })
        assertEquals(OemFamily.PIXEL, pixelProfile.family)
        assertFalse(pixelProfile.hyperOs.isHyperOs)

        var now = 10_000L
        val store = OemDictationStore(MemoryPrefs(), clockMs = { now })
        store.recordLockedTileTap()
        assertFalse(store.wasLockedTileSilentlyDropped())
        now = 12_000L
        assertTrue(store.wasLockedTileSilentlyDropped())
        store.markLockScreenDictateStarted()
        assertFalse(store.wasLockedTileSilentlyDropped())
        assertTrue(store.isLockScreenVerified())
    }
}
