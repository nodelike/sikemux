package com.nodelike.sikemux.voice

import com.nodelike.sikemux.core.DeviceAccess
import com.nodelike.sikemux.core.WireJson
import com.nodelike.sikemux.notify.MemoryPrefs
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import kotlinx.serialization.json.boolean
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import uniffi.sikemux_mobile.ConnectionInterface
import java.lang.reflect.Proxy
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

class VoiceStoreDictationTest {
    private class FakeCaptureHandle : VoiceCaptureHandle {
        var chunkSink: ((VoiceAudioChunk) -> Unit)? = null
        var startedCount = 0
        var stoppedCount = 0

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
            stoppedCount += 1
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
    fun `startDictation preserves core and agentId so stopDictation calls host and returns transcript`() =
        runBlocking {
            val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
            try {
                val calls = CopyOnWriteArrayList<Pair<String, String>>()
                val capture = FakeCaptureHandle()
                val conn =
                    fakeConnection { method, params ->
                        calls += method to params
                        when (method) {
                            "voiceDictationStart" -> """{"sessionId":"vd-518"}"""
                            "voiceDictationAudio" -> """{"partialText":"hello world"}"""
                            "voiceDictationStop" ->
                                """{"sessionId":"vd-518","rawText":"hello world","polishedText":"Hello world."}"""
                            else -> "{}"
                        }
                    }
                val store =
                    VoiceStore(
                        prefs = MemoryPrefs(),
                        openConnections = { listOf("host-mac-1" to conn) },
                        deviceAccess = { DeviceAccess.FULL },
                        scope = scope,
                        ioDispatcher = Dispatchers.Unconfined,
                        capture = capture,
                    )

                val delivered = CompletableDeferred<Pair<String, Boolean>>()
                store.startDictation(core = "host-mac-1", agentId = "agent-chief") { text, send ->
                    delivered.complete(text to send)
                }

                val active = store.state.value.dictation
                assertEquals(DictationPhase.LISTENING, active.phase)
                assertEquals("host-mac-1", active.core)
                assertEquals("agent-chief", active.agentId)
                assertEquals("vd-518", active.sessionId)
                assertEquals(1, capture.startedCount)

                capture.chunkSink?.invoke(VoiceAudioChunk(byteArrayOf(1, 2, 3, 4), 0.5f, sequence = 1L, isFinal = true))
                store.stopDictation(sendImmediately = false)

                val (transcript, sendImmediately) = withTimeout(2_000) { delivered.await() }
                assertEquals("Hello world.", transcript)
                assertEquals(false, sendImmediately)
                assertNull(store.state.value.notice)
                assertEquals(DictationPhase.IDLE, store.state.value.dictation.phase)

                val stopCall = calls.firstOrNull { it.first == "voiceDictationStop" }
                val stopParams =
                    WireJson.parseToJsonElement(
                        checkNotNull(stopCall) { "expected voiceDictationStop RPC on host-mac-1" }.second,
                    ).jsonObject
                assertEquals("vd-518", stopParams["sessionId"]?.jsonPrimitive?.content)
                assertEquals(false, stopParams["cancel"]?.jsonPrimitive?.boolean)
            } finally {
                scope.cancel()
            }
        }

    @Test
    fun `cancelDictation resolves connection by core and sends cancel stop`() =
        runBlocking {
            val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
            try {
                val calls = CopyOnWriteArrayList<Pair<String, String>>()
                val conn =
                    fakeConnection { method, params ->
                        calls += method to params
                        when (method) {
                            "voiceDictationStart" -> """{"sessionId":"vd-cancel"}"""
                            else -> "{}"
                        }
                    }
                val store =
                    VoiceStore(
                        prefs = MemoryPrefs(),
                        openConnections = { listOf("host-mac-1" to conn) },
                        deviceAccess = { DeviceAccess.FULL },
                        scope = scope,
                        ioDispatcher = Dispatchers.Unconfined,
                        capture = FakeCaptureHandle(),
                    )

                store.startDictation(core = "host-mac-1", agentId = "agent-chief") { _, _ -> }
                store.cancelDictation()

                val stopCall = calls.firstOrNull { it.first == "voiceDictationStop" }
                val stopParams =
                    WireJson.parseToJsonElement(
                        checkNotNull(stopCall) { "expected voiceDictationStop cancel RPC" }.second,
                    ).jsonObject
                assertEquals("vd-cancel", stopParams["sessionId"]?.jsonPrimitive?.content)
                assertEquals(true, stopParams["cancel"]?.jsonPrimitive?.boolean)
            } finally {
                scope.cancel()
            }
        }

    @Test
    fun `stopDictation reports watch-only and rpc errors distinctly instead of host disconnected`() =
        runBlocking {
            val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
            try {
                var access = DeviceAccess.FULL
                var failStop = false
                val conn =
                    fakeConnection { method, _ ->
                        when (method) {
                            "voiceDictationStart" -> """{"sessionId":"vd-diag"}"""
                            "voiceDictationStop" -> {
                                if (failStop) error("dictation stop timed out after 120s")
                                """{"sessionId":"vd-diag","rawText":"ok"}"""
                            }
                            else -> "{}"
                        }
                    }
                val store =
                    VoiceStore(
                        prefs = MemoryPrefs(),
                        openConnections = { listOf("host-mac-1" to conn) },
                        deviceAccess = { access },
                        scope = scope,
                        ioDispatcher = Dispatchers.Unconfined,
                        capture = FakeCaptureHandle(),
                    )

                store.startDictation(core = "host-mac-1", agentId = "agent-chief") { _, _ -> }
                access = DeviceAccess.WATCH
                store.stopDictation(sendImmediately = false)
                assertEquals(WATCH_ONLY_DICTATION_NOTICE, store.state.value.notice?.message)

                access = DeviceAccess.FULL
                failStop = true
                store.startDictation(core = "host-mac-1", agentId = "agent-chief") { _, _ -> }
                store.stopDictation(sendImmediately = false)
                assertEquals("dictation stop timed out after 120s", store.state.value.notice?.message)
            } finally {
                scope.cancel()
            }
        }

    @Test
    fun `cancelDictation while cleaning suppresses stale transcript callback`() =
        runBlocking {
            val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
            try {
                val stopStarted = CountDownLatch(1)
                val releaseStop = CountDownLatch(1)
                val conn =
                    fakeConnection { method, params ->
                        when (method) {
                            "voiceDictationStart" -> """{"sessionId":"vd-race"}"""
                            "voiceDictationStop" -> {
                                val cancel =
                                    WireJson.parseToJsonElement(params).jsonObject["cancel"]?.jsonPrimitive?.boolean
                                if (cancel == false) {
                                    stopStarted.countDown()
                                    releaseStop.await(2, TimeUnit.SECONDS)
                                    """{"sessionId":"vd-race","polishedText":"Should not deliver."}"""
                                } else {
                                    "{}"
                                }
                            }
                            else -> "{}"
                        }
                    }
                val store =
                    VoiceStore(
                        prefs = MemoryPrefs(),
                        openConnections = { listOf("host-mac-1" to conn) },
                        deviceAccess = { DeviceAccess.FULL },
                        scope = scope,
                        ioDispatcher = Dispatchers.IO,
                        capture = FakeCaptureHandle(),
                    )

                var delivered = false
                store.startDictation(core = "host-mac-1", agentId = "agent-chief") { _, _ -> delivered = true }
                withTimeout(2_000) {
                    while (store.state.value.dictation.sessionId == null) {
                        kotlinx.coroutines.delay(5)
                    }
                }
                store.stopDictation(sendImmediately = true)
                assertTrue(stopStarted.await(2, TimeUnit.SECONDS))
                store.cancelDictation()
                releaseStop.countDown()
                kotlinx.coroutines.delay(50)
                assertEquals(false, delivered)
                assertNull(store.state.value.notice)
            } finally {
                scope.cancel()
            }
        }

    @Test
    fun `stopDictation before sessionId is ready surfaces session-not-ready and cancels late start`() =
        runBlocking {
            val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
            try {
                val startEntered = CountDownLatch(1)
                val releaseStart = CountDownLatch(1)
                val cancelSent = CountDownLatch(1)
                val conn =
                    fakeConnection { method, params ->
                        when (method) {
                            "voiceDictationStart" -> {
                                startEntered.countDown()
                                releaseStart.await(2, TimeUnit.SECONDS)
                                """{"sessionId":"vd-late"}"""
                            }
                            "voiceDictationStop" -> {
                                val obj = WireJson.parseToJsonElement(params).jsonObject
                                if (obj["sessionId"]?.jsonPrimitive?.content == "vd-late" &&
                                    obj["cancel"]?.jsonPrimitive?.boolean == true
                                ) {
                                    cancelSent.countDown()
                                }
                                "{}"
                            }
                            else -> "{}"
                        }
                    }
                val store =
                    VoiceStore(
                        prefs = MemoryPrefs(),
                        openConnections = { listOf("host-mac-1" to conn) },
                        deviceAccess = { DeviceAccess.FULL },
                        scope = scope,
                        ioDispatcher = Dispatchers.IO,
                        capture = FakeCaptureHandle(),
                    )

                store.startDictation(core = "host-mac-1", agentId = "agent-chief") { _, _ -> }
                assertTrue(startEntered.await(2, TimeUnit.SECONDS))
                store.stopDictation(sendImmediately = false)
                withTimeout(2_000) {
                    while (store.state.value.notice == null) {
                        kotlinx.coroutines.delay(5)
                    }
                }
                assertEquals("Dictation stopped before recording started.", store.state.value.notice?.message)
                releaseStart.countDown()
                assertTrue(cancelSent.await(2, TimeUnit.SECONDS), "expected late session to be cancelled")
            } finally {
                scope.cancel()
            }
        }
}
