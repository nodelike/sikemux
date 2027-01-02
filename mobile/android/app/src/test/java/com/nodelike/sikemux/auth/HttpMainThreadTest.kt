package com.nodelike.sikemux.auth

import com.nodelike.sikemux.stash.StashApi
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.runBlocking
import okhttp3.MediaType
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Protocol
import okhttp3.Response
import okhttp3.ResponseBody
import okio.Buffer
import okio.BufferedSource
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertNotEquals
import org.junit.jupiter.api.Assertions.assertNotNull
import org.junit.jupiter.api.Test
import org.junit.jupiter.api.io.TempDir
import java.io.File
import java.nio.file.Path
import java.util.Base64
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicReference

class HttpMainThreadTest {
    private class MemorySecrets : SecretStore {
        private val values = mutableMapOf<String, String>()

        override fun read(name: String): String? = values[name]

        override fun write(
            name: String,
            value: String?,
        ) {
            if (value == null) values.remove(name) else values[name] = value
        }
    }

    private val testConfig =
        AccountConfig(
            clerkPublishableKey =
                "pk_test_" + Base64.getEncoder().encodeToString("clerk.example.test$".toByteArray()),
            apiUrl = "https://api.example.test",
            scheme = "sikemux",
            googleClientId = "client-id",
            appVersion = "0.2.4",
        )

    private fun threadCheckingClient(
        mainThread: Thread,
        payload: String,
        contentType: String = "application/json",
        readThread: AtomicReference<Thread>,
        closeThread: AtomicReference<Thread>,
    ): OkHttpClient =
        OkHttpClient
            .Builder()
            .addInterceptor { chain ->
                val body =
                    object : ResponseBody() {
                        override fun contentType(): MediaType = contentType.toMediaType()

                        override fun contentLength(): Long = payload.toByteArray().size.toLong()

                        override fun source(): BufferedSource {
                            val current = Thread.currentThread()
                            check(current !== mainThread) { "ResponseBody read on main thread" }
                            readThread.set(current)
                            return Buffer().writeUtf8(payload)
                        }

                        override fun close() {
                            val current = Thread.currentThread()
                            check(current !== mainThread) { "ResponseBody closed on main thread" }
                            closeThread.set(current)
                            super.close()
                        }
                    }
                Response
                    .Builder()
                    .request(chain.request())
                    .protocol(Protocol.HTTP_1_1)
                    .code(200)
                    .message("OK")
                    .body(body)
                    .build()
            }.build()

    private fun withMainDispatcher(block: suspend (mainThread: Thread) -> Unit) {
        val executor = Executors.newSingleThreadExecutor { runnable -> Thread(runnable, "test-main") }
        val dispatcher = executor.asCoroutineDispatcher()
        try {
            runBlocking(dispatcher) {
                block(Thread.currentThread())
            }
        } finally {
            dispatcher.close()
            executor.shutdownNow()
        }
    }

    @Test
    fun clerkClientReadsAndClosesResponseOffMainThread() =
        withMainDispatcher { mainThread ->
            val readThread = AtomicReference<Thread>()
            val closeThread = AtomicReference<Thread>()
            val http =
                threadCheckingClient(
                    mainThread = mainThread,
                    payload = """{"response":{"sessions":[]},"client":null}""",
                    readThread = readThread,
                    closeThread = closeThread,
                )
            val clerk = ClerkClient(testConfig, MemorySecrets(), http)
            val state = clerk.clientState()
            assertNotNull(state)
            assertNotNull(readThread.get())
            assertNotNull(closeThread.get())
            assertNotEquals(mainThread, readThread.get())
            assertNotEquals(mainThread, closeThread.get())
        }

    @Test
    fun accountApiReadsAndClosesResponseOffMainThread() =
        withMainDispatcher { mainThread ->
            val readThread = AtomicReference<Thread>()
            val closeThread = AtomicReference<Thread>()
            val http =
                threadCheckingClient(
                    mainThread = mainThread,
                    payload = """{"devices":[]}""",
                    readThread = readThread,
                    closeThread = closeThread,
                )
            val api = AccountApi(testConfig, http) { "jwt-token" }
            val hosts = api.hosts()
            assertEquals(emptyList<WireDevice>(), hosts)
            assertNotNull(readThread.get())
            assertNotNull(closeThread.get())
            assertNotEquals(mainThread, readThread.get())
            assertNotEquals(mainThread, closeThread.get())
        }

    @Test
    fun stashApiUploadReadsAndClosesResponseOffMainThread(
        @TempDir tempDir: Path,
    ) = withMainDispatcher { mainThread ->
        val readThread = AtomicReference<Thread>()
        val closeThread = AtomicReference<Thread>()
        val http =
            threadCheckingClient(
                mainThread = mainThread,
                payload = """{"id":"item-1","kind":"file","createdAt":"2026-01-01T00:00:00Z"}""",
                readThread = readThread,
                closeThread = closeThread,
            )
        val api = AccountApi(testConfig, http) { "jwt-token" }
        val stashApi = StashApi(api, testConfig.apiUrl, http) { "jwt-token" }
        val source = File(tempDir.toFile(), "item.bin").apply { writeText("stashed-bytes") }
        val stashed = stashApi.upload(source, name = "item.bin", mime = "application/octet-stream")
        assertEquals("item-1", stashed.id)
        assertNotNull(readThread.get())
        assertNotNull(closeThread.get())
        assertNotEquals(mainThread, readThread.get())
        assertNotEquals(mainThread, closeThread.get())
    }
}
