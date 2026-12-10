package com.nodelike.sikemux.core

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.Serializable
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertNotNull
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import org.junit.jupiter.api.io.TempDir
import java.io.File

class KeptViewTest {
    @Serializable
    private data class CachedArtifact(
        val id: String,
        val html: String,
    )

    @Test
    fun `atomic view save and flush round trips DeviceView with no leftover tmp files`(
        @TempDir tempDir: File,
    ) = runBlocking {
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
        try {
            val cache =
                KeptView(
                    cacheRoot = tempDir,
                    scope = scope,
                    ioDispatcher = Dispatchers.Unconfined,
                    viewSaveDelayMs = 60_000L,
                )
            val world = ShowcaseWorld.defaultMultiHost()
            val rawView = world.viewFor(ShowcaseWorld.STUDIO_CORE)
            val decoded = WireJson.decodeFromString<DeviceView>(rawView)

            cache.saveView(ShowcaseWorld.STUDIO_CORE, decoded, rawView)
            cache.flush()

            val loaded = cache.loadView(ShowcaseWorld.STUDIO_CORE)
            assertEquals(decoded, loaded)

            val viewsDir = File(tempDir, "views")
            val tmpFiles = viewsDir.listFiles()?.filter { it.name.endsWith(".tmp") }.orEmpty()
            assertTrue(tmpFiles.isEmpty())

            cache.forgetHost(ShowcaseWorld.STUDIO_CORE)
            assertNull(cache.loadView(ShowcaseWorld.STUDIO_CORE))
        } finally {
            scope.cancel()
        }
    }

    @Test
    fun `swr cache enforces per-entry byte limit and total byte cap eviction`(
        @TempDir tempDir: File,
    ) = runBlocking {
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
        var now = 1_000L
        try {
            val cache =
                KeptView(
                    cacheRoot = tempDir,
                    scope = scope,
                    ioDispatcher = Dispatchers.Unconfined,
                    swrSaveDelayMs = 0L,
                    maxSwrEntryBytes = 400L,
                    maxTotalBytes = 550L,
                    clockMs = { now },
                )

            val huge = CachedArtifact(id = "too-big", html = "x".repeat(600))
            cache.saveCached("host1:artifact:huge", huge, CachedArtifact.serializer())
            cache.flush()
            assertNull(cache.loadCached("host1:artifact:huge", CachedArtifact.serializer()))

            val first = CachedArtifact(id = "one", html = "a".repeat(200))
            cache.saveCached("host1:artifact:1", first, CachedArtifact.serializer())
            cache.flush()
            val firstFiles = File(tempDir, "swr").listFiles().orEmpty()
            firstFiles.forEach { it.setLastModified(1_000L) }

            now = 2_000L
            val second = CachedArtifact(id = "two", html = "b".repeat(200))
            cache.saveCached("host1:artifact:2", second, CachedArtifact.serializer())
            cache.flush()
            File(tempDir, "swr").listFiles().orEmpty()
                .filter { it.name.contains("host1_artifact_2") }
                .forEach { it.setLastModified(2_000L) }

            now = 3_000L
            val third = CachedArtifact(id = "three", html = "c".repeat(200))
            cache.saveCached("host1:artifact:3", third, CachedArtifact.serializer())
            cache.flush()

            assertTrue(cache.totalDiskBytes() <= 550L)
            assertNull(cache.loadCached("host1:artifact:1", CachedArtifact.serializer()))
            assertNotNull(cache.loadCached("host1:artifact:3", CachedArtifact.serializer()))
        } finally {
            scope.cancel()
        }
    }

    @Test
    fun `swr cache honors custom maxBytes above default limit and serves pending writes immediately`(
        @TempDir tempDir: File,
    ) = runBlocking {
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
        try {
            val cache =
                KeptView(
                    cacheRoot = tempDir,
                    scope = scope,
                    ioDispatcher = Dispatchers.Unconfined,
                    swrSaveDelayMs = 60_000L,
                    maxSwrEntryBytes = 400L,
                    maxTotalBytes = 10_000L,
                )

            val largeChat = CachedArtifact(id = "chief", html = "z".repeat(700))
            cache.saveCached("host1:chat:chief", largeChat, CachedArtifact.serializer(), maxBytes = 2_000L)

            val beforeFlush = cache.loadCached("host1:chat:chief", CachedArtifact.serializer())
            assertEquals(largeChat, beforeFlush)

            cache.flush()
            val afterFlush = cache.loadCached("host1:chat:chief", CachedArtifact.serializer())
            assertEquals(largeChat, afterFlush)
        } finally {
            scope.cancel()
        }
    }
}
